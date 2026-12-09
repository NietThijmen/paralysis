//! Placeholder view models.
//!
//! These stand in for the workspace crate's types until it exists; once it does, the
//! UI should render those directly and this module goes away. The conversion to an
//! [`HttpRequest`] here is likewise a stand-in for variable resolution: it handles
//! relative URLs and auth, and refuses `{{ variables }}` rather than sending them.

use base64::Engine;
use gpui::SharedString;
use paralysis_http::{Body, HttpRequest};

/// Relative URLs in the demo tree are joined to this until `config.yaml` exists.
pub const DEMO_BASE_URL: &str = "https://httpbingo.org";

#[allow(dead_code)] // `Custom` arrives with the workspace loader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
    Custom(SharedString),
}

impl Method {
    /// The verbs offered in the method dropdown.
    pub const COMMON: [Method; 7] = [
        Method::Get,
        Method::Post,
        Method::Put,
        Method::Patch,
        Method::Delete,
        Method::Head,
        Method::Options,
    ];

    pub fn as_str(&self) -> &str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
            Method::Head => "HEAD",
            Method::Options => "OPTIONS",
            Method::Custom(verb) => verb,
        }
    }
}

/// One row of a query or header table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyValue {
    pub name: String,
    pub value: String,
    pub enabled: bool,
}

impl KeyValue {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self { name: name.into(), value: value.into(), enabled: true }
    }

    fn is_blank(&self) -> bool {
        self.name.trim().is_empty() && self.value.is_empty()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BodyKind {
    #[default]
    None,
    Json,
    Text,
    Xml,
    /// `application/x-www-form-urlencoded`, written as `name=value` lines.
    Form,
}

impl BodyKind {
    pub const ALL: [BodyKind; 5] = [BodyKind::None, BodyKind::Json, BodyKind::Text, BodyKind::Xml, BodyKind::Form];

    pub fn label(self) -> &'static str {
        match self {
            BodyKind::None => "None",
            BodyKind::Json => "JSON",
            BodyKind::Text => "Text",
            BodyKind::Xml => "XML",
            BodyKind::Form => "Form",
        }
    }

    fn content_type(self) -> Option<&'static str> {
        match self {
            BodyKind::None => None,
            BodyKind::Json => Some("application/json"),
            BodyKind::Text => Some("text/plain; charset=utf-8"),
            BodyKind::Xml => Some("application/xml"),
            BodyKind::Form => Some("application/x-www-form-urlencoded"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RequestBody {
    pub kind: BodyKind,
    pub content: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AuthKind {
    #[default]
    None,
    Bearer,
    Basic,
}

impl AuthKind {
    pub const ALL: [AuthKind; 3] = [AuthKind::None, AuthKind::Bearer, AuthKind::Basic];

    pub fn label(self) -> &'static str {
        match self {
            AuthKind::None => "None",
            AuthKind::Bearer => "Bearer token",
            AuthKind::Basic => "Basic",
        }
    }
}

/// Auth as edited. All fields are kept when switching kinds, so flipping back and
/// forth does not lose what was typed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Auth {
    pub kind: AuthKind,
    pub token: String,
    pub username: String,
    pub password: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestItem {
    /// Path relative to `requests/` without the extension, e.g. `users/get-user`.
    pub id: SharedString,
    pub name: SharedString,
    pub method: Method,
    pub url: String,
    pub query: Vec<KeyValue>,
    pub headers: Vec<KeyValue>,
    pub auth: Auth,
    pub body: RequestBody,
}

impl RequestItem {
    fn new(id: &'static str, method: Method, url: &'static str) -> Self {
        Self {
            id: id.into(),
            name: id.rsplit('/').next().unwrap_or(id).into(),
            method,
            url: url.into(),
            query: Vec::new(),
            headers: Vec::new(),
            auth: Auth::default(),
            body: RequestBody::default(),
        }
    }

    fn query(mut self, name: &str, value: &str) -> Self {
        self.query.push(KeyValue::new(name, value));
        self
    }

    fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push(KeyValue::new(name, value));
        self
    }

    fn body(mut self, kind: BodyKind, content: &str) -> Self {
        self.body = RequestBody { kind, content: content.into() };
        self
    }

    fn auth(mut self, auth: Auth) -> Self {
        self.auth = auth;
        self
    }

    /// Build the request to send. `base_url` is joined to relative URLs.
    pub fn to_http(&self, base_url: &str) -> Result<HttpRequest, String> {
        let url = self.url.trim();
        if url.is_empty() {
            return Err("The URL is empty".into());
        }
        let mut request = HttpRequest::new(self.method.as_str(), resolve_url(base_url, url));

        let enabled = |rows: &[KeyValue]| -> Vec<(String, String)> {
            rows.iter()
                .filter(|row| row.enabled && !row.name.trim().is_empty())
                .map(|row| (row.name.trim().to_string(), row.value.clone()))
                .collect()
        };
        request.query = enabled(&self.query);
        request.headers = enabled(&self.headers);

        let has_header = |name: &str| request.headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(name));
        match self.auth.kind {
            AuthKind::None => {}
            _ if has_header("authorization") => {}
            AuthKind::Bearer => {
                request.headers.push(("Authorization".into(), format!("Bearer {}", self.auth.token.trim())));
            }
            AuthKind::Basic => {
                let credentials = format!("{}:{}", self.auth.username, self.auth.password);
                let encoded = base64::engine::general_purpose::STANDARD.encode(credentials);
                request.headers.push(("Authorization".into(), format!("Basic {encoded}")));
            }
        }

        if let Some(content_type) = self.body.kind.content_type() {
            let data = match self.body.kind {
                BodyKind::Form => encode_form(&self.body.content),
                _ => self.body.content.clone(),
            };
            request.body = Body::with_type(content_type, data.into_bytes());
        }

        check_no_variables(&request)?;
        Ok(request)
    }

    /// True when nothing but blank table rows differ from `other`.
    pub fn same_content(&self, other: &RequestItem) -> bool {
        let strip = |item: &RequestItem| {
            let mut item = item.clone();
            item.query.retain(|row| !row.is_blank());
            item.headers.retain(|row| !row.is_blank());
            item
        };
        strip(self) == strip(other)
    }
}

fn resolve_url(base_url: &str, url: &str) -> String {
    if url.contains("://") || url.starts_with("{{") {
        url.to_string()
    } else if url.starts_with('/') {
        format!("{}{url}", base_url.trim_end_matches('/'))
    } else if url.starts_with("localhost") || url.starts_with("127.") {
        format!("http://{url}")
    } else if url.contains('.') && !url.starts_with('.') {
        format!("https://{url}")
    } else {
        format!("{}/{url}", base_url.trim_end_matches('/'))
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

#[derive(Clone, Debug)]
pub enum TreeNode {
    Folder {
        id: SharedString,
        name: SharedString,
        children: Vec<TreeNode>,
    },
    Request(RequestItem),
}

fn folder(id: &'static str, children: Vec<RequestItem>) -> TreeNode {
    TreeNode::Folder {
        id: id.into(),
        name: id.rsplit('/').next().unwrap_or(id).into(),
        children: children.into_iter().map(TreeNode::Request).collect(),
    }
}

/// Sample requests against [`DEMO_BASE_URL`], covering the response viewer's cases.
pub fn demo_tree() -> Vec<TreeNode> {
    use Method::*;
    vec![
        folder(
            "basics",
            vec![
                RequestItem::new("basics/get", Get, "/get").query("hello", "world"),
                RequestItem::new("basics/post-json", Post, "/post")
                    .header("X-Request-Id", "demo-1")
                    .body(BodyKind::Json, "{\n  \"email\": \"me@example.com\",\n  \"name\": \"Test User\"\n}"),
                RequestItem::new("basics/post-form", Post, "/post").body(BodyKind::Form, "name=Test User\nrole=admin"),
                RequestItem::new("basics/headers", Get, "/headers").header("X-Custom", "paralysis"),
                RequestItem::new("basics/delete", Delete, "/delete"),
            ],
        ),
        folder(
            "auth",
            vec![
                RequestItem::new("auth/basic", Get, "/basic-auth/user/passwd").auth(Auth {
                    kind: AuthKind::Basic,
                    username: "user".into(),
                    password: "passwd".into(),
                    ..Default::default()
                }),
                RequestItem::new("auth/bearer", Get, "/bearer").auth(Auth {
                    kind: AuthKind::Bearer,
                    token: "demo-token".into(),
                    ..Default::default()
                }),
            ],
        ),
        folder(
            "debugging",
            vec![
                RequestItem::new("debugging/redirects", Get, "/redirect/3"),
                RequestItem::new("debugging/not-found", Get, "/status/404"),
                RequestItem::new("debugging/server-error", Get, "/status/500"),
                RequestItem::new("debugging/slow", Get, "/delay/3"),
                RequestItem::new("debugging/set-cookie", Get, "/response-headers")
                    .query("Set-Cookie", "flavor=oatmeal; Path=/; HttpOnly")
                    .query("Cache-Control", "no-store"),
                RequestItem::new("debugging/html", Get, "/html"),
                RequestItem::new("debugging/binary", Get, "/bytes/512"),
                RequestItem::new("debugging/unresolved-variable", Get, "/anything/{{ user_id }}"),
            ],
        ),
        TreeNode::Request(RequestItem::new("health", Get, "/status/200")),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(url: &'static str) -> RequestItem {
        RequestItem::new("t", Method::Get, url)
    }

    #[test]
    fn resolves_urls() {
        let base = "https://api.test/";
        assert_eq!(resolve_url(base, "/users"), "https://api.test/users");
        assert_eq!(resolve_url(base, "users"), "https://api.test/users");
        assert_eq!(resolve_url(base, "http://x.test/a"), "http://x.test/a");
        assert_eq!(resolve_url(base, "example.com/a"), "https://example.com/a");
        assert_eq!(resolve_url(base, "localhost:8080/a"), "http://localhost:8080/a");
    }

    #[test]
    fn skips_disabled_and_empty_rows() {
        let mut request = item("/a");
        request.query = vec![
            KeyValue::new("a", "1"),
            KeyValue { enabled: false, ..KeyValue::new("b", "2") },
            KeyValue::new("  ", "x"),
        ];
        let http = request.to_http("http://h").unwrap();
        assert_eq!(http.query, vec![("a".to_string(), "1".to_string())]);
    }

    #[test]
    fn adds_auth_unless_a_header_sets_it() {
        let mut request = item("/a").auth(Auth {
            kind: AuthKind::Basic,
            username: "user".into(),
            password: "passwd".into(),
            ..Default::default()
        });
        let http = request.to_http("http://h").unwrap();
        assert_eq!(http.headers, vec![("Authorization".to_string(), "Basic dXNlcjpwYXNzd2Q=".to_string())]);

        request = request.header("authorization", "Custom x");
        let http = request.to_http("http://h").unwrap();
        assert_eq!(http.headers.len(), 1);
        assert_eq!(http.headers[0].1, "Custom x");
    }

    #[test]
    fn encodes_bodies() {
        let http = item("/a").body(BodyKind::Form, "name=Test User\na&b=c=d").to_http("http://h").unwrap();
        let Body::Bytes { content_type, data } = http.body else { panic!() };
        assert_eq!(content_type.as_deref(), Some("application/x-www-form-urlencoded"));
        assert_eq!(String::from_utf8(data).unwrap(), "name=Test+User&a=&b=c%3Dd");

        let http = item("/a").body(BodyKind::None, "ignored").to_http("http://h").unwrap();
        assert!(http.body.is_none());
    }

    #[test]
    fn refuses_unresolved_variables() {
        let err = item("/users/{{ id }}").to_http("http://h").unwrap_err();
        assert!(err.contains("{{ id }}"), "{err}");
        let err = item("/a").header("X", "{{token}}").to_http("http://h").unwrap_err();
        assert!(err.contains("{{ token }}"), "{err}");
    }

    #[test]
    fn blank_rows_do_not_count_as_edits() {
        let original = item("/a");
        let mut edited = original.clone();
        edited.headers.push(KeyValue::default());
        assert!(edited.same_content(&original));
        edited.headers.push(KeyValue::new("X", ""));
        assert!(!edited.same_content(&original));
    }
}
