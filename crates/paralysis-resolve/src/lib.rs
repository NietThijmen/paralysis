//! The bridge from workspace requests to what the HTTP layer sends.
//!
//! The request types come from `paralysis-workspace`. Turning one into an
//! [`HttpRequest`] here is a stand-in for variable resolution: it joins relative URLs
//! to `defaults.base_url`, adds default headers and auth, and refuses `{{ variables }}`
//! rather than sending them. The GUI and the CLI both go through [`to_http`], so a
//! request is sent the same way from either.

use base64::Engine;
use paralysis_http::{Body, HttpRequest};
use paralysis_workspace::{AuthKind, BodyKind, Defaults, KeyValue, Request};

/// Build the request to send. Relative URLs are joined to `defaults.base_url`, and
/// default headers are added unless the request sets the same one.
pub fn to_http(item: &Request, defaults: &Defaults) -> Result<HttpRequest, String> {
    let url = item.url.trim();
    if url.is_empty() {
        return Err("The URL is empty".into());
    }
    let url = match resolve_url(defaults.base_url.as_deref(), url) {
        Some(url) => url,
        None => return Err("The URL is relative, but config.yaml has no defaults.base_url".into()),
    };
    let mut request = HttpRequest::new(item.method.as_str(), url);

    let enabled = |rows: &[KeyValue]| -> Vec<(String, String)> {
        rows.iter()
            .filter(|row| row.enabled && !row.name.trim().is_empty())
            .map(|row| (row.name.trim().to_string(), row.value.clone()))
            .collect()
    };
    request.query = enabled(&item.query);
    request.headers = enabled(&item.headers);
    for (name, value) in enabled(&defaults.headers) {
        if !request.headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(&name)) {
            request.headers.push((name, value));
        }
    }

    let has_header = |name: &str| request.headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(name));
    match item.auth.kind {
        // Folder auth is not resolved yet, so inheriting sends no auth.
        AuthKind::None | AuthKind::Inherit => {}
        _ if has_header("authorization") => {}
        AuthKind::Bearer => {
            request.headers.push(("Authorization".into(), format!("Bearer {}", item.auth.token.trim())));
        }
        AuthKind::Basic => {
            let credentials = format!("{}:{}", item.auth.username, item.auth.password);
            let encoded = base64::engine::general_purpose::STANDARD.encode(credentials);
            request.headers.push(("Authorization".into(), format!("Basic {encoded}")));
        }
        kind => return Err(format!("{} auth is not supported yet", kind.label())),
    }

    if let Some(content_type) = item.body.kind.content_type() {
        let data = match item.body.kind {
            BodyKind::Form => encode_form(&item.body.content),
            _ => item.body.content.clone(),
        };
        request.body = Body::with_type(content_type, data.into_bytes());
    }

    check_no_variables(&request)?;
    Ok(request)
}

/// `None` when `url` is relative and there is no base URL to join it to.
fn resolve_url(base_url: Option<&str>, url: &str) -> Option<String> {
    let join = |sep: &str| base_url.map(|base| format!("{}{sep}{url}", base.trim_end_matches('/')));
    if url.contains("://") || url.starts_with("{{") {
        Some(url.to_string())
    } else if url.starts_with('/') {
        join("")
    } else if url.starts_with("localhost") || url.starts_with("127.") {
        Some(format!("http://{url}"))
    } else if url.contains('.') && !url.starts_with('.') {
        Some(format!("https://{url}"))
    } else {
        join("/")
    }
}

/// `a=1` lines (or `&`-joined pairs) to `a=1&b=2`, percent-encoding each part.
fn encode_form(content: &str) -> String {
    content
        .split(['\n', '&'])
        .map(str::trim)
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            format!("{}={}", form_escape(name.trim()), form_escape(value.trim()))
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn form_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => out.push(byte as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Variable resolution does not exist yet. Sending `{{ name }}` literally would hit
/// the server with garbage, so it is an error that names the variable instead.
fn check_no_variables(request: &HttpRequest) -> Result<(), String> {
    let mut texts: Vec<&str> = vec![&request.url];
    for (name, value) in request.query.iter().chain(&request.headers) {
        texts.push(name);
        texts.push(value);
    }
    let body = match &request.body {
        Body::Bytes { data, .. } => String::from_utf8_lossy(data).into_owned(),
        Body::None => String::new(),
    };
    texts.push(&body);
    for text in texts {
        if let Some(start) = text.find("{{") {
            let rest = &text[start + 2..];
            let name = rest.find("}}").map_or(rest, |end| &rest[..end]).trim();
            return Err(format!("Variables are not supported yet: {{{{ {name} }}}}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use paralysis_workspace::{Auth, Method};

    fn item(url: &str) -> Request {
        Request::new("t", "t.yaml", Method::Get, url)
    }

    fn defaults(base_url: &str) -> Defaults {
        Defaults { base_url: Some(base_url.into()), ..Default::default() }
    }

    #[test]
    fn resolves_urls() {
        let base = Some("https://api.test/");
        assert_eq!(resolve_url(base, "/users").unwrap(), "https://api.test/users");
        assert_eq!(resolve_url(base, "users").unwrap(), "https://api.test/users");
        assert_eq!(resolve_url(base, "http://x.test/a").unwrap(), "http://x.test/a");
        assert_eq!(resolve_url(base, "example.com/a").unwrap(), "https://example.com/a");
        assert_eq!(resolve_url(base, "localhost:8080/a").unwrap(), "http://localhost:8080/a");
        assert_eq!(resolve_url(None, "/users"), None);
        assert_eq!(resolve_url(None, "http://x.test/a").unwrap(), "http://x.test/a");
    }

    #[test]
    fn relative_url_without_base_url_is_an_error() {
        let err = to_http(&item("/a"), &Defaults::default()).unwrap_err();
        assert!(err.contains("base_url"), "{err}");
    }

    #[test]
    fn skips_disabled_and_empty_rows() {
        let mut request = item("/a");
        request.query = vec![
            KeyValue::new("a", "1"),
            KeyValue { enabled: false, ..KeyValue::new("b", "2") },
            KeyValue::new("  ", "x"),
        ];
        let http = to_http(&request, &defaults("http://h")).unwrap();
        assert_eq!(http.query, vec![("a".to_string(), "1".to_string())]);
    }

    #[test]
    fn default_headers_unless_the_request_sets_them() {
        let mut request = item("/a");
        request.headers.push(KeyValue::new("accept", "text/plain"));
        let mut defaults = defaults("http://h");
        defaults.headers = vec![KeyValue::new("Accept", "application/json"), KeyValue::new("X-Client", "p")];
        let http = to_http(&request, &defaults).unwrap();
        assert_eq!(
            http.headers,
            vec![("accept".to_string(), "text/plain".to_string()), ("X-Client".to_string(), "p".to_string())]
        );
    }

    #[test]
    fn adds_auth_unless_a_header_sets_it() {
        let mut request = item("/a");
        request.auth = Auth { kind: AuthKind::Basic, username: "user".into(), password: "passwd".into(), ..Default::default() };
        let http = to_http(&request, &defaults("http://h")).unwrap();
        assert_eq!(http.headers, vec![("Authorization".to_string(), "Basic dXNlcjpwYXNzd2Q=".to_string())]);

        request.headers.push(KeyValue::new("authorization", "Custom x"));
        let http = to_http(&request, &defaults("http://h")).unwrap();
        assert_eq!(http.headers.len(), 1);
        assert_eq!(http.headers[0].1, "Custom x");
    }

    #[test]
    fn encodes_bodies() {
        let mut request = item("/a");
        request.body = paralysis_workspace::RequestBody::text(BodyKind::Form, "name=Test User\na&b=c=d");
        let http = to_http(&request, &defaults("http://h")).unwrap();
        let Body::Bytes { content_type, data } = http.body else { panic!() };
        assert_eq!(content_type.as_deref(), Some("application/x-www-form-urlencoded"));
        assert_eq!(String::from_utf8(data).unwrap(), "name=Test+User&a=&b=c%3Dd");

        request.body.kind = BodyKind::None;
        assert!(to_http(&request, &defaults("http://h")).unwrap().body.is_none());
    }

    #[test]
    fn refuses_unresolved_variables() {
        let err = to_http(&item("/users/{{ id }}"), &defaults("http://h")).unwrap_err();
        assert!(err.contains("{{ id }}"), "{err}");
        let mut request = item("/a");
        request.headers.push(KeyValue::new("X", "{{token}}"));
        let err = to_http(&request, &defaults("http://h")).unwrap_err();
        assert!(err.contains("{{ token }}"), "{err}");
    }
}
