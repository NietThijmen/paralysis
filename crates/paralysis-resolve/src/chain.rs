//! `extract` and `assert`: reading values out of a response.
//!
//! Both use the same paths:
//!
//! - `status`, `time` (milliseconds), `size` (bytes)
//! - `body` (the whole body as text) and `body.<path>` (into the JSON body, see
//!   [`paralysis_vars::path`])
//! - `headers.<name>` (case-insensitive) and `cookies.<name>` (from `Set-Cookie`)
//!
//! An assert is `<path> <op> <value>`, with `==`, `!=`, `<`, `<=`, `>`, `>=`,
//! `contains`, `matches` (a regular expression), or `<path> exists` and
//! `<path> not exists`. The value is a quoted string, a number, `true`, `false`,
//! `null`, or a bare word; `{{ variables }}` in it are resolved first.

use paralysis_http::HttpResponse;
use paralysis_script::TestResult;
use paralysis_vars::path;
use serde_json::Value;

/// The value at `path` in `response`. `Ok(None)` when there is nothing there.
pub fn read(response: &HttpResponse, expr: &str) -> Result<Option<Value>, String> {
    let expr = expr.trim();
    let (head, tail) = match expr.find(['.', '[']) {
        Some(at) => (&expr[..at], expr[at..].strip_prefix('.').unwrap_or(&expr[at..])),
        None => (expr, ""),
    };
    match head {
        "status" if tail.is_empty() => Ok(Some(response.status.into())),
        "time" if tail.is_empty() => Ok(Some((response.timing.total.as_millis() as u64).into())),
        "size" if tail.is_empty() => Ok(Some(response.body.len().into())),
        "body" if tail.is_empty() => Ok(Some(response.text().into_owned().into())),
        "body" => {
            let json: Value =
                serde_json::from_slice(&response.body).map_err(|_| "the body is not JSON".to_string())?;
            Ok(path::select(&json, tail)?.cloned())
        }
        "headers" | "header" if !tail.is_empty() => Ok(response.header(tail).map(|v| v.to_string().into())),
        "cookies" | "cookie" if !tail.is_empty() => Ok(cookie(response, tail).map(Value::from)),
        _ => Err(format!("`{expr}` is not a response path; use status, time, size, body.<path>, headers.<name> or cookies.<name>")),
    }
}

fn cookie(response: &HttpResponse, name: &str) -> Option<String> {
    response
        .headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case("set-cookie"))
        .filter_map(|(_, value)| value.split(';').next()?.split_once('='))
        .find(|(n, _)| n.trim() == name)
        .map(|(_, v)| v.trim().to_string())
}

/// Run `extract` rows (name → path). Returns the values found and a note for each
/// path that found nothing.
pub fn extract(response: &HttpResponse, rows: &[(String, String)]) -> (Vec<(String, String)>, Vec<String>) {
    let mut values = Vec::new();
    let mut notes = Vec::new();
    for (name, expr) in rows {
        match read(response, expr) {
            Ok(Some(value)) => values.push((name.clone(), path::to_text(&value))),
            Ok(None) => notes.push(format!("extract {name}: nothing at {expr}")),
            Err(err) => notes.push(format!("extract {name}: {err}")),
        }
    }
    (values, notes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Contains,
    Matches,
    Exists,
    NotExists,
}

/// Split an assert into its path, operator and value.
fn parse_assert(text: &str) -> Result<(&str, Op, &str), String> {
    let text = text.trim();
    for (suffix, op) in [(" not exists", Op::NotExists), (" exists", Op::Exists)] {
        if let Some(path) = text.strip_suffix(suffix) {
            return Ok((path.trim(), op, ""));
        }
    }
    let ops = [
        ("==", Op::Eq),
        ("!=", Op::Ne),
        ("<=", Op::Le),
        (">=", Op::Ge),
        ("<", Op::Lt),
        (">", Op::Gt),
        (" contains ", Op::Contains),
        (" matches ", Op::Matches),
    ];
    let found = ops.iter().filter_map(|(token, op)| text.find(token).map(|at| (at, *token, *op))).min_by_key(|(at, ..)| *at);
    match found {
        Some((at, token, op)) => Ok((text[..at].trim(), op, text[at + token.len()..].trim())),
        None => Err(format!("`{text}` has no operator; use ==, !=, <, <=, >, >=, contains, matches or exists")),
    }
}

/// A literal on the right of an assert.
fn literal(text: &str) -> Value {
    let text = text.trim();
    for quote in ['"', '\''] {
        if let Some(inner) = text.strip_prefix(quote).and_then(|t| t.strip_suffix(quote)) {
            return Value::String(inner.to_string());
        }
    }
    match text {
        "true" => true.into(),
        "false" => false.into(),
        "null" => Value::Null,
        _ => text.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map_or_else(|| text.into(), Value::Number),
    }
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn equal(a: &Value, b: &Value) -> bool {
    match (number(a), number(b)) {
        (Some(x), Some(y)) if !matches!((a, b), (Value::String(_), Value::String(_))) => x == y,
        _ => a == b || path::to_text(a) == path::to_text(b),
    }
}

/// Evaluate `assertion`; `rendered` is its text with variables resolved (or why that
/// failed).
pub fn check(response: &HttpResponse, assertion: &str, rendered: &Result<String, String>) -> TestResult {
    let result = |passed: bool, detail: Option<String>| TestResult { name: assertion.to_string(), passed, detail };
    let text = match rendered {
        Ok(text) => text,
        Err(err) => return result(false, Some(err.clone())),
    };
    let (path, op, expected) = match parse_assert(text) {
        Ok(parts) => parts,
        Err(err) => return result(false, Some(err)),
    };
    let actual = match read(response, path) {
        Ok(actual) => actual,
        Err(err) => return result(false, Some(err)),
    };
    let shown = |value: &Option<Value>| value.as_ref().map_or("nothing".to_string(), |v| v.to_string());
    match op {
        Op::Exists => return result(actual.is_some(), actual.is_none().then(|| format!("nothing at {path}"))),
        Op::NotExists => return result(actual.is_none(), actual.as_ref().map(|v| format!("{path} is {v}"))),
        _ => {}
    }
    let Some(actual_value) = actual.as_ref() else {
        return result(false, Some(format!("nothing at {path}")));
    };
    let expected_value = literal(expected);
    let passed = match op {
        Op::Eq => equal(actual_value, &expected_value),
        Op::Ne => !equal(actual_value, &expected_value),
        Op::Lt | Op::Le | Op::Gt | Op::Ge => match (number(actual_value), number(&expected_value)) {
            (Some(a), Some(b)) => match op {
                Op::Lt => a < b,
                Op::Le => a <= b,
                Op::Gt => a > b,
                _ => a >= b,
            },
            _ => return result(false, Some(format!("{} and {expected} must both be numbers", shown(&actual)))),
        },
        Op::Contains => match actual_value {
            Value::Array(items) => items.iter().any(|item| equal(item, &expected_value)),
            Value::Object(map) => map.contains_key(&path::to_text(&expected_value)),
            other => path::to_text(other).contains(&path::to_text(&expected_value)),
        },
        Op::Matches => match regex::Regex::new(&path::to_text(&expected_value)) {
            Ok(re) => re.is_match(&path::to_text(actual_value)),
            Err(err) => return result(false, Some(format!("bad regular expression: {err}"))),
        },
        Op::Exists | Op::NotExists => unreachable!("handled above"),
    };
    result(passed, (!passed).then(|| format!("{path} is {}", shown(&actual))))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use paralysis_http::Timing;

    use super::*;

    fn response() -> HttpResponse {
        HttpResponse {
            status: 201,
            reason: None,
            version: "HTTP/1.1".into(),
            url: "http://h.test/".into(),
            method: "POST".into(),
            headers: vec![
                ("Content-Type".into(), "application/json".into()),
                ("Set-Cookie".into(), "session=abc; Path=/; HttpOnly".into()),
                ("Location".into(), "/users/7".into()),
            ],
            body: br#"{"id":7,"email":"a@b.test","tags":["x","y"],"ok":true,"n":"12"}"#.to_vec(),
            remote_addr: None,
            resolved: vec![],
            redirects: vec![],
            timing: Timing { total: Duration::from_millis(80), ..Default::default() },
        }
    }

    #[test]
    fn reads_paths() {
        let r = response();
        assert_eq!(read(&r, "status").unwrap(), Some(201.into()));
        assert_eq!(read(&r, "body.id").unwrap(), Some(7.into()));
        assert_eq!(read(&r, "body.tags[1]").unwrap(), Some("y".into()));
        assert_eq!(read(&r, "headers.location").unwrap(), Some("/users/7".into()));
        assert_eq!(read(&r, "cookies.session").unwrap(), Some("abc".into()));
        assert_eq!(read(&r, "body.missing").unwrap(), None);
        assert!(read(&r, "nonsense").is_err());
    }

    #[test]
    fn extracts() {
        let rows = [("id".to_string(), "body.id".to_string()), ("gone".to_string(), "body.nope".to_string())];
        let (values, notes) = extract(&response(), &rows);
        assert_eq!(values, [("id".to_string(), "7".to_string())]);
        assert_eq!(notes, ["extract gone: nothing at body.nope"]);
    }

    #[test]
    fn asserts() {
        let r = response();
        let pass = |text: &str| {
            let result = check(&r, text, &Ok(text.to_string()));
            assert!(result.passed, "{text}: {:?}", result.detail);
        };
        let fail = |text: &str| assert!(!check(&r, text, &Ok(text.to_string())).passed, "{text}");
        pass("status == 201");
        pass("status != 200");
        pass("status >= 200");
        pass("status < 300");
        pass("time < 1000");
        pass("body.email == \"a@b.test\"");
        pass("body.email == a@b.test");
        pass("body.ok == true");
        pass("body.n == 12");
        pass("body.tags contains x");
        pass("body contains a@b");
        pass("body.email matches ^a@.+\\.test$");
        pass("body.id exists");
        pass("body.nope not exists");
        pass("headers.content-type contains json");
        fail("status == 200");
        fail("body.nope exists");
        fail("body.nope == 1");
        fail("body.email > 3");
        fail("status");
        let detail = check(&r, "status == 200", &Ok("status == 200".into())).detail;
        assert_eq!(detail.as_deref(), Some("status is 201"));
        let unresolved = check(&r, "body.email == {{ x }}", &Err("Unknown variable {{ x }}".into()));
        assert_eq!((unresolved.passed, unresolved.detail.as_deref()), (false, Some("Unknown variable {{ x }}")));
    }
}
