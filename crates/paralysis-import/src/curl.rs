//! curl commands to requests and back.
//!
//! Parsing covers what browsers' "Copy as cURL" and API docs produce: `-X`, `-H`,
//! `-d` and its variants, `--json`, `-F`, `-u`, `-b`, `-A`, `-e`, `-G`, `-I`, `-k`,
//! `-L`, `--max-time`, and `--url`. Flags that only change curl's own output are
//! skipped; any other flag is reported, so nothing is silently lost.

use std::time::Duration;

use paralysis_http::{Body, HttpRequest};
use paralysis_workspace::{Auth, BodyKind, FormPart, KeyValue, Method, Request, RequestBody};

/// A parsed command, and the flags that were not understood.
#[derive(Debug)]
pub struct Imported {
    pub request: Request,
    pub ignored: Vec<String>,
}

/// Split a shell command line into words: quotes, `$'…'`, backslashes and line
/// continuations as a POSIX shell (and Windows' `^` continuations) handle them.
pub fn split(command: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('\n') => {}
                Some('\r') if chars.peek() == Some(&'\n') => {
                    chars.next();
                }
                Some(next) => {
                    word.push(next);
                    in_word = true;
                }
                None => {}
            },
            '^' if matches!(chars.peek(), Some('\n' | '\r')) => {
                while matches!(chars.peek(), Some('\n' | '\r')) {
                    chars.next();
                }
            }
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => word.push(c),
                        None => return Err("A single quote is not closed".into()),
                    }
                }
            }
            '$' if chars.peek() == Some(&'\'') => {
                chars.next();
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some('\\') => match chars.next() {
                            Some('n') => word.push('\n'),
                            Some('t') => word.push('\t'),
                            Some('r') => word.push('\r'),
                            Some('0') => word.push('\0'),
                            Some('u') | Some('x') => {
                                let hex: String = std::iter::from_fn(|| chars.next_if(|c| c.is_ascii_hexdigit())).take(4).collect();
                                if let Some(c) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                                    word.push(c);
                                }
                            }
                            Some(c) => word.push(c),
                            None => return Err("A $' quote is not closed".into()),
                        },
                        Some(c) => word.push(c),
                        None => return Err("A $' quote is not closed".into()),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(c @ ('"' | '\\' | '$' | '`')) => word.push(c),
                            Some('\n') => {}
                            Some(c) => {
                                word.push('\\');
                                word.push(c);
                            }
                            None => return Err("A double quote is not closed".into()),
                        },
                        Some(c) => word.push(c),
                        None => return Err("A double quote is not closed".into()),
                    }
                }
            }
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            c => {
                word.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
}

/// Flags that take a value.
const WITH_VALUE: &[&str] = &[
    "-X", "--request", "-H", "--header", "-d", "--data", "--data-raw", "--data-binary", "--data-ascii",
    "--data-urlencode", "--json", "-F", "--form", "--form-string", "-u", "--user", "-b", "--cookie", "-A",
    "--user-agent", "-e", "--referer", "--url", "-m", "--max-time", "--connect-timeout", "-o", "--output",
    "--max-redirs", "-w", "--write-out", "-x", "--proxy", "--retry", "-c", "--cookie-jar", "--cacert", "--cert",
    "--key", "-T", "--upload-file", "--resolve", "--oauth2-bearer",
];

/// Flags that change only curl's own behaviour or output.
const SKIPPED: &[&str] = &[
    "-s", "--silent", "-S", "--show-error", "-v", "--verbose", "-i", "--include", "--compressed", "-#",
    "--progress-bar", "-f", "--fail", "--fail-with-body", "-o", "--output", "-w", "--write-out", "-c",
    "--cookie-jar", "--http1.1", "--http2", "--http2-prior-knowledge", "-N", "--no-buffer", "--retry",
];

/// Turn a curl command into a request with id `id` (its file is not set).
pub fn parse(command: &str, id: &str) -> Result<Imported, String> {
    let words = split(command.trim())?;
    let mut words = words.into_iter().peekable();
    match words.next() {
        Some(first) if first == "curl" || first.ends_with("/curl") || first.eq_ignore_ascii_case("curl.exe") => {}
        _ => return Err("The command does not start with curl".into()),
    }

    let mut method: Option<String> = None;
    let mut url: Option<String> = None;
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut data: Vec<String> = Vec::new();
    let mut data_is_json = false;
    let mut form: Vec<FormPart> = Vec::new();
    let mut user: Option<String> = None;
    let mut get = false;
    let mut head = false;
    let mut options = paralysis_workspace::Options::default();
    let mut ignored = Vec::new();
    let mut bearer: Option<String> = None;

    // Expand `-sSL` into `-s -S -L` and `-XPOST` into `-X POST`.
    let mut args: Vec<String> = Vec::new();
    for word in words.by_ref() {
        if word.starts_with("--") || !word.starts_with('-') || word.len() <= 2 {
            match word.split_once('=') {
                Some((flag, value)) if word.starts_with("--") && WITH_VALUE.contains(&flag) => {
                    args.push(flag.to_string());
                    args.push(value.to_string());
                }
                _ => args.push(word),
            }
            continue;
        }
        let flag = &word[..2];
        if WITH_VALUE.contains(&flag) {
            args.push(flag.to_string());
            args.push(word[2..].to_string());
        } else {
            args.extend(word[1..].chars().map(|c| format!("-{c}")));
        }
    }

    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if !arg.starts_with('-') || arg == "-" {
            url.get_or_insert(arg);
            continue;
        }
        let takes_value = WITH_VALUE.contains(&arg.as_str());
        let value = if takes_value {
            Some(args.next().ok_or_else(|| format!("{arg} needs a value"))?)
        } else {
            None
        };
        let value = value.unwrap_or_default();
        match arg.as_str() {
            "-X" | "--request" => method = Some(value.to_uppercase()),
            "--url" => url = Some(value),
            "-H" | "--header" => {
                if let Some((name, value)) = value.split_once(':') {
                    headers.push((name.trim().to_string(), value.trim().to_string()));
                }
            }
            "-d" | "--data" | "--data-ascii" | "--data-binary" => {
                if let Some(file) = value.strip_prefix('@') {
                    ignored.push(format!("{arg} @{file} (body from a file; set it in the Body tab)"));
                } else {
                    data.push(value);
                }
            }
            "--data-raw" => data.push(value),
            "--data-urlencode" => data.push(match value.split_once('=') {
                Some((name, value)) => format!("{name}={}", encode(value)),
                None => encode(&value),
            }),
            "--json" => {
                data.push(value);
                data_is_json = true;
            }
            "-F" | "--form" | "--form-string" => {
                let (name, value) = value.split_once('=').unwrap_or((value.as_str(), ""));
                let mut part = match value.strip_prefix('@').filter(|_| arg != "--form-string") {
                    Some(path) => {
                        let (path, rest) = path.split_once(';').unwrap_or((path, ""));
                        let mut part = FormPart::file(name, path);
                        part.content_type = rest.strip_prefix("type=").unwrap_or_default().to_string();
                        part
                    }
                    None => FormPart::text(name, value),
                };
                part.enabled = true;
                form.push(part);
            }
            "-u" | "--user" => user = Some(value),
            "--oauth2-bearer" => bearer = Some(value),
            "-b" | "--cookie" => headers.push(("Cookie".into(), value)),
            "-A" | "--user-agent" => headers.push(("User-Agent".into(), value)),
            "-e" | "--referer" => headers.push(("Referer".into(), value)),
            "-G" | "--get" => get = true,
            "-I" | "--head" => head = true,
            "-k" | "--insecure" => options.verify_tls = Some(false),
            "-L" | "--location" => options.follow_redirects = Some(true),
            "--max-redirs" => options.max_redirects = value.parse().ok(),
            "-m" | "--max-time" => {
                options.timeout = value.parse::<f64>().ok().map(Duration::from_secs_f64);
            }
            other if SKIPPED.contains(&other) => {}
            other => ignored.push(if takes_value { format!("{other} {value}") } else { other.to_string() }),
        }
    }

    let url = url.ok_or("The command has no URL")?;
    let (url, mut query) = split_query(&url);
    if get && !data.is_empty() {
        query.extend(data.drain(..).flat_map(|d| parse_pairs(&d)));
    }
    let method = match (method, head) {
        (Some(method), _) => method,
        (None, true) => "HEAD".into(),
        (None, false) if !data.is_empty() || !form.is_empty() => "POST".into(),
        (None, false) => "GET".into(),
    };

    let mut request = Request::new(id, "", Method::parse(&method), url);
    request.query = query;
    request.options = options;

    // Content-Type decides the body kind; a header the body kind implies is dropped.
    let content_type = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.to_ascii_lowercase());
    if !form.is_empty() {
        request.body = RequestBody { kind: BodyKind::Multipart, parts: form, ..Default::default() };
    } else if !data.is_empty() {
        let text = data.join("&");
        let kind = match content_type.as_deref() {
            _ if data_is_json => BodyKind::Json,
            Some(ct) if ct.contains("json") => BodyKind::Json,
            Some(ct) if ct.contains("xml") => BodyKind::Xml,
            Some(ct) if ct.contains("graphql") => BodyKind::GraphQl,
            Some(ct) if ct.contains("x-www-form-urlencoded") => BodyKind::Form,
            None => BodyKind::Form,
            Some(_) => BodyKind::Text,
        };
        request.body = match kind {
            // Form bodies are edited one pair per line.
            BodyKind::Form => RequestBody::text(
                BodyKind::Form,
                parse_pairs(&text).into_iter().map(|kv| format!("{}={}", kv.name, kv.value)).collect::<Vec<_>>().join("\n"),
            ),
            BodyKind::Json => RequestBody::text(
                BodyKind::Json,
                serde_json::from_str::<serde_json::Value>(&text)
                    .and_then(|v| serde_json::to_string_pretty(&v))
                    .unwrap_or(text),
            ),
            kind => RequestBody::text(kind, text),
        };
    }
    let implied = request.body.kind.content_type();
    request.headers = headers
        .into_iter()
        .filter(|(name, value)| {
            !(name.eq_ignore_ascii_case("content-type")
                && (implied.is_some_and(|ct| value.to_ascii_lowercase().starts_with(ct))
                    || request.body.kind == BodyKind::Multipart))
        })
        .map(|(name, value)| KeyValue::new(name, value))
        .collect();

    // An Authorization header of a known kind becomes auth.
    if let Some(ix) = request.headers.iter().position(|h| h.name.eq_ignore_ascii_case("authorization")) {
        let value = request.headers[ix].value.clone();
        if let Some(token) = value.strip_prefix("Bearer ") {
            request.auth = Auth::bearer(token.trim());
            request.headers.remove(ix);
        } else if let Some((user, pass)) = value.strip_prefix("Basic ").and_then(decode_basic) {
            request.auth = Auth::basic(user, pass);
            request.headers.remove(ix);
        }
    }
    if let Some(user) = user {
        let (name, password) = user.split_once(':').unwrap_or((user.as_str(), ""));
        request.auth = Auth::basic(name, password);
    }
    if let Some(token) = bearer {
        request.auth = Auth::bearer(token);
    }
    Ok(Imported { request, ignored })
}

fn split_query(url: &str) -> (String, Vec<KeyValue>) {
    match url.split_once('?') {
        Some((base, query)) => {
            let (query, fragment) = query.split_once('#').map_or((query, ""), |(q, f)| (q, f));
            let base = if fragment.is_empty() { base.to_string() } else { format!("{base}#{fragment}") };
            (base, parse_pairs(query))
        }
        None => (url.to_string(), Vec::new()),
    }
}

/// `a=1&b=x%20y` to rows, decoded.
fn parse_pairs(text: &str) -> Vec<KeyValue> {
    text.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            KeyValue::new(decode(name), decode(value))
        })
        .collect()
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => match u8::from_str_radix(&text[i + 1..i + 3], 16) {
                Ok(byte) => {
                    out.push(byte);
                    i += 2;
                }
                Err(_) => out.push(b'%'),
            },
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect()
}

fn decode_basic(encoded: &str) -> Option<(String, String)> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bits = 0u32;
    let mut count = 0;
    let mut out = Vec::new();
    for c in encoded.trim().bytes().filter(|c| *c != b'=') {
        let value = ALPHABET.iter().position(|a| *a == c)? as u32;
        bits = (bits << 6) | value;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    let text = String::from_utf8(out).ok()?;
    let (user, pass) = text.split_once(':')?;
    Some((user.to_string(), pass.to_string()))
}

/// Quote `text` for a POSIX shell.
pub fn quote(text: &str) -> String {
    if !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c)) {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// The curl command that sends `request` (a resolved request, as sent).
pub fn export(request: &HttpRequest) -> String {
    let mut url = request.url.clone();
    if !request.query.is_empty() {
        let query: Vec<String> = request
            .query
            .iter()
            .map(|(name, value)| format!("{}={}", encode(name), encode(value)))
            .collect();
        url.push(if url.contains('?') { '&' } else { '?' });
        url.push_str(&query.join("&"));
    }
    let mut parts = vec!["curl".to_string()];
    let has_body = !matches!(request.body, Body::None);
    if !(request.method == "GET" || (request.method == "POST" && has_body)) {
        parts.push(format!("-X {}", request.method));
    }
    parts.push(quote(&url));
    for (name, value) in &request.headers {
        parts.push(format!("-H {}", quote(&format!("{name}: {value}"))));
    }
    if let Body::Bytes { content_type, data } = &request.body {
        if let Some(ct) = content_type {
            if !request.headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("content-type")) {
                parts.push(format!("-H {}", quote(&format!("Content-Type: {ct}"))));
            }
        }
        match std::str::from_utf8(data) {
            Ok(text) => parts.push(format!("--data-raw {}", quote(text))),
            Err(_) => parts.push("--data-binary @body.bin".to_string()),
        }
    }
    if !request.options.verify_tls {
        parts.push("-k".into());
    }
    if request.options.follow_redirects {
        parts.push("-L".into());
    }
    if let Some(timeout) = request.options.timeout {
        parts.push(format!("--max-time {}", timeout.as_secs_f64()));
    }
    parts.join(" \\\n  ")
}

/// The curl command for `request` as written, `{{ variables }}` and all. A URL that
/// starts with `/` is joined to `base_url` (config's `defaults.base_url`, as written).
/// Auth of a kind curl can express directly becomes a header or `-u`; other kinds are
/// left out.
pub fn export_raw(request: &Request, base_url: Option<&str>) -> String {
    let url = match base_url.filter(|base| !base.trim().is_empty()) {
        Some(base) if request.url.starts_with('/') => format!("{}{}", base.trim().trim_end_matches('/'), request.url),
        _ => request.url.clone(),
    };
    let mut http = HttpRequest::new(request.method.as_str(), url);
    let enabled = |rows: &[KeyValue]| -> Vec<(String, String)> {
        rows.iter().filter(|r| r.enabled && !r.name.trim().is_empty()).map(|r| (r.name.clone(), r.value.clone())).collect()
    };
    http.query = enabled(&request.query);
    http.headers = enabled(&request.headers);
    let auth = &request.auth;
    match auth.kind {
        paralysis_workspace::AuthKind::Bearer => http.headers.push(("Authorization".into(), format!("Bearer {}", auth.token))),
        paralysis_workspace::AuthKind::ApiKey if auth.key_in == paralysis_workspace::ApiKeyIn::Header => {
            http.headers.push((auth.key_name.clone(), auth.key_value.clone()))
        }
        paralysis_workspace::AuthKind::ApiKey => http.query.push((auth.key_name.clone(), auth.key_value.clone())),
        _ => {}
    }
    let body = &request.body;
    if body.kind.has_text() && !body.content.is_empty() {
        let text = match body.kind {
            BodyKind::Form => body.content.lines().filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join("&"),
            BodyKind::GraphQl => {
                let variables = serde_json::from_str::<serde_json::Value>(&body.variables).unwrap_or(serde_json::Value::Null);
                serde_json::json!({ "query": body.content, "variables": variables }).to_string()
            }
            _ => body.content.clone(),
        };
        let content_type = body.kind.content_type().map(str::to_string);
        http.body = Body::Bytes { content_type, data: text.into_bytes() };
    }
    http.options.follow_redirects = request.options.follow_redirects.unwrap_or(false);
    http.options.verify_tls = request.options.verify_tls.unwrap_or(true);
    http.options.timeout = request.options.timeout;
    let mut command = export(&http);
    if auth.kind == paralysis_workspace::AuthKind::Basic {
        command.push_str(&format!(" \\\n  -u {}", quote(&format!("{}:{}", auth.username, auth.password))));
    }
    if body.kind == BodyKind::Multipart {
        for part in body.parts.iter().filter(|p| p.enabled) {
            let value = if part.file { format!("{}=@{}", part.name, part.value) } else { format!("{}={}", part.name, part.value) };
            command.push_str(&format!(" \\\n  -F {}", quote(&value)));
        }
    }
    command
}

/// A file name for an imported request: the URL's last path segment, slugged.
pub fn suggested_stem(request: &Request) -> String {
    let path = request.url.split(['?', '#']).next().unwrap_or_default();
    let path = path.split_once("://").map_or(path, |(_, rest)| rest.split_once('/').map_or("", |(_, p)| p));
    let segment = path.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
    let slug: String = segment
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let method = request.method.as_str().to_ascii_lowercase();
    if slug.is_empty() { method } else { format!("{method}-{slug}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_shell_words() {
        assert_eq!(split(r#"curl 'a b' "c \"d\"" e\ f"#).unwrap(), ["curl", "a b", "c \"d\"", "e f"]);
        assert_eq!(split("curl \\\n  -H x").unwrap(), ["curl", "-H", "x"]);
        assert_eq!(split(r"curl $'a\nb\'c'").unwrap(), ["curl", "a\nb'c"]);
        assert!(split("curl 'open").is_err());
    }

    #[test]
    fn parses_a_browser_command() {
        let command = r#"curl 'https://api.example.com/users?page=2&q=a%20b' \
  -H 'accept: application/json' \
  -H 'authorization: Bearer abc.def' \
  -H 'content-type: application/json' \
  --data-raw '{"name":"Ada"}' \
  --compressed -sSL"#;
        let imported = parse(command, "users/create").unwrap();
        let r = imported.request;
        assert!(imported.ignored.is_empty(), "{:?}", imported.ignored);
        assert_eq!(r.method, Method::Post);
        assert_eq!(r.url, "https://api.example.com/users");
        assert_eq!(r.query, [KeyValue::new("page", "2"), KeyValue::new("q", "a b")]);
        assert_eq!(r.headers, [KeyValue::new("accept", "application/json")]);
        assert_eq!(r.auth, Auth::bearer("abc.def"));
        assert_eq!(r.body.kind, BodyKind::Json);
        assert_eq!(r.body.content, "{\n  \"name\": \"Ada\"\n}");
        assert_eq!(r.options.follow_redirects, Some(true));
    }

    #[test]
    fn parses_forms_users_and_flags() {
        let r = parse("curl -XPUT https://x.test/a -d a=1 -d 'b=two words' -u ada:pw -k --max-time 2.5", "a").unwrap().request;
        assert_eq!(r.method, Method::Put);
        assert_eq!(r.body.kind, BodyKind::Form);
        assert_eq!(r.body.content, "a=1\nb=two words");
        assert_eq!(r.auth, Auth::basic("ada", "pw"));
        assert_eq!(r.options.verify_tls, Some(false));
        assert_eq!(r.options.timeout, Some(Duration::from_millis(2500)));

        let r = parse("curl https://x.test/up -F name=ada -F 'file=@pics/a.png;type=image/png'", "u").unwrap().request;
        assert_eq!(r.method, Method::Post);
        assert_eq!(r.body.kind, BodyKind::Multipart);
        assert_eq!(r.body.parts[1].value, "pics/a.png");
        assert!(r.body.parts[1].file);
        assert_eq!(r.body.parts[1].content_type, "image/png");

        let r = parse("curl -G https://x.test/s -d q=rust --weird", "s").unwrap();
        assert_eq!(r.request.method, Method::Get);
        assert_eq!(r.request.query, [KeyValue::new("q", "rust")]);
        assert_eq!(r.ignored, ["--weird"]);

        let r = parse("curl -H 'Authorization: Basic YWRhOnB3' https://x.test", "b").unwrap().request;
        assert_eq!(r.auth, Auth::basic("ada", "pw"));
        assert!(parse("wget https://x", "x").is_err());
        assert!(parse("curl -H x", "x").is_err());
    }

    #[test]
    fn exports_raw_requests_and_names_them() {
        let mut r = Request::new("a", "", Method::Post, "{{ base_url }}/users/{{ id }}");
        r.auth = Auth::bearer("{{ token }}");
        r.body = RequestBody::text(BodyKind::Form, "a=1\nb=2");
        let command = export_raw(&r, None);
        let joined = export_raw(&Request::new("b", "", Method::Get, "/me"), Some("{{ base_url }}/"));
        assert!(joined.contains("'{{ base_url }}/me'"), "{joined}");
        assert!(command.contains("'{{ base_url }}/users/{{ id }}'"), "{command}");
        assert!(command.contains("-H 'Authorization: Bearer {{ token }}'"), "{command}");
        assert!(command.contains("--data-raw 'a=1&b=2'"), "{command}");
        assert_eq!(suggested_stem(&r), "post-id");
        let r = Request::new("a", "", Method::Get, "https://x.test/api/v1/Users/");
        assert_eq!(suggested_stem(&r), "get-users");
        assert_eq!(suggested_stem(&Request::new("a", "", Method::Get, "https://x.test")), "get");
    }

    #[test]
    fn exports_and_parses_back() {
        let mut http = HttpRequest::new("PATCH", "https://x.test/a b");
        http.query.push(("q".into(), "it's".into()));
        http.headers.push(("X-Name".into(), "O'Brien".into()));
        http.body = Body::json(r#"{"a":1}"#);
        http.options.follow_redirects = false;
        let command = export(&http);
        let back = parse(&command, "x").unwrap().request;
        assert_eq!(back.method, Method::Patch);
        assert_eq!(back.url, "https://x.test/a b");
        assert_eq!(back.query, [KeyValue::new("q", "it's")]);
        assert_eq!(back.headers, [KeyValue::new("X-Name", "O'Brien")]);
        assert_eq!(back.body.kind, BodyKind::Json);
    }
}
