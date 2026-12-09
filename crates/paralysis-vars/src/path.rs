//! Dotted paths into JSON: `data.items[0].id`, `items.0.id`, `["odd.key"].x`.
//!
//! A deliberately small language shared by variables (`response.x.body.<path>`),
//! `extract`, `assert` and the response filter. An empty path is the whole document.

use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Key(String),
    Index(usize),
}

/// Parse a path into steps.
pub fn parse(path: &str) -> Result<Vec<Step>, String> {
    let path = path.trim();
    let path = path.strip_prefix('$').unwrap_or(path);
    let mut steps = Vec::new();
    let mut chars = path.chars().peekable();
    let mut key = String::new();
    let flush = |key: &mut String, steps: &mut Vec<Step>| {
        if !key.is_empty() {
            let step = match key.parse::<usize>() {
                Ok(ix) => Step::Index(ix),
                Err(_) => Step::Key(std::mem::take(key)),
            };
            key.clear();
            steps.push(step);
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '.' => flush(&mut key, &mut steps),
            '[' => {
                flush(&mut key, &mut steps);
                let mut inner = String::new();
                let quote = chars.peek().copied().filter(|q| *q == '"' || *q == '\'');
                if let Some(quote) = quote {
                    chars.next();
                    loop {
                        match chars.next() {
                            Some(c) if c == quote => break,
                            Some('\\') => inner.extend(chars.next()),
                            Some(c) => inner.push(c),
                            None => return Err(format!("unclosed quote in `{path}`")),
                        }
                    }
                    if chars.next() != Some(']') {
                        return Err(format!("expected `]` after a quoted key in `{path}`"));
                    }
                    steps.push(Step::Key(inner));
                } else {
                    loop {
                        match chars.next() {
                            Some(']') => break,
                            Some(c) => inner.push(c),
                            None => return Err(format!("unclosed `[` in `{path}`")),
                        }
                    }
                    let ix = inner.trim().parse().map_err(|_| format!("`[{inner}]` is not an index in `{path}`"))?;
                    steps.push(Step::Index(ix));
                }
            }
            c => key.push(c),
        }
    }
    flush(&mut key, &mut steps);
    Ok(steps)
}

/// The value at `path` in `value`, if there is one.
pub fn select<'a>(value: &'a Value, path: &str) -> Result<Option<&'a Value>, String> {
    let steps = parse(path)?;
    let mut current = value;
    for step in &steps {
        let next = match (step, current) {
            (Step::Key(key), Value::Object(map)) => map.get(key),
            (Step::Index(ix), Value::Array(items)) => items.get(*ix),
            // `items.0` on an object with a key named "0".
            (Step::Index(ix), Value::Object(map)) => map.get(&ix.to_string()),
            _ => None,
        };
        match next {
            Some(next) => current = next,
            None => return Ok(None),
        }
    }
    Ok(Some(current))
}

/// A JSON value as variable text: strings without quotes, everything else as JSON.
pub fn to_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn selects() {
        let doc = json!({ "data": { "items": [{ "id": 7 }, { "id": 8 }], "odd.key": "x", "0": "zero" } });
        let get = |path: &str| select(&doc, path).unwrap().cloned();
        assert_eq!(get("data.items[1].id"), Some(json!(8)));
        assert_eq!(get("data.items.0.id"), Some(json!(7)));
        assert_eq!(get("$.data.items[0]"), Some(json!({ "id": 7 })));
        assert_eq!(get("data[\"odd.key\"]"), Some(json!("x")));
        assert_eq!(get("data.0"), Some(json!("zero")));
        assert_eq!(get(""), Some(doc.clone()));
        assert_eq!(get("data.missing"), None);
        assert_eq!(get("data.items[9]"), None);
        assert!(select(&doc, "data[x]").is_err());
        assert!(select(&doc, "data[\"x").is_err());
    }

    #[test]
    fn text() {
        assert_eq!(to_text(&json!("a")), "a");
        assert_eq!(to_text(&json!(1.5)), "1.5");
        assert_eq!(to_text(&json!({ "a": true })), "{\"a\":true}");
        assert_eq!(to_text(&json!(null)), "");
    }
}
