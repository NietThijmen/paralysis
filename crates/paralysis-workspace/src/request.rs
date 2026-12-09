//! The request model and its YAML form (`requests/**/*.yaml`).

use std::path::PathBuf;

use serde_yaml_ng::{Mapping, Value};

use crate::yaml;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
    Custom(String),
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

    pub fn parse(text: &str) -> Method {
        let verb = text.trim().to_ascii_uppercase();
        Method::COMMON.into_iter().find(|m| m.as_str() == verb).unwrap_or(Method::Custom(verb))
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

    pub fn is_blank(&self) -> bool {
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

    /// The `body.type` value in a request file.
    pub fn as_str(self) -> &'static str {
        match self {
            BodyKind::None => "none",
            BodyKind::Json => "json",
            BodyKind::Text => "text",
            BodyKind::Xml => "xml",
            BodyKind::Form => "form",
        }
    }

    pub fn content_type(self) -> Option<&'static str> {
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
    /// Use the enclosing folder's auth. The default when a file has no `auth`.
    #[default]
    Inherit,
    None,
    Bearer,
    Basic,
}

impl AuthKind {
    pub const ALL: [AuthKind; 4] = [AuthKind::Inherit, AuthKind::None, AuthKind::Bearer, AuthKind::Basic];

    pub fn label(self) -> &'static str {
        match self {
            AuthKind::Inherit => "Inherit",
            AuthKind::None => "None",
            AuthKind::Bearer => "Bearer token",
            AuthKind::Basic => "Basic",
        }
    }

    /// The `auth.type` value in a request file.
    pub fn as_str(self) -> &'static str {
        match self {
            AuthKind::Inherit => "inherit",
            AuthKind::None => "none",
            AuthKind::Bearer => "bearer",
            AuthKind::Basic => "basic",
        }
    }
}

/// Auth as edited. All fields are kept when switching kinds, so flipping back and
/// forth does not lose what was typed; only the current kind's fields are saved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Auth {
    pub kind: AuthKind,
    pub token: String,
    pub username: String,
    pub password: String,
}

impl Auth {
    /// Equal as far as the file is concerned: fields of other kinds do not count.
    fn same_saved(&self, other: &Auth) -> bool {
        self.kind == other.kind
            && match self.kind {
                AuthKind::Inherit | AuthKind::None => true,
                AuthKind::Bearer => self.token == other.token,
                AuthKind::Basic => self.username == other.username && self.password == other.password,
            }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// Path relative to `requests/` without the extension, e.g. `users/get-user`.
    pub id: String,
    /// The file it was loaded from or is saved to.
    pub file: PathBuf,
    pub name: String,
    pub method: Method,
    pub url: String,
    pub query: Vec<KeyValue>,
    pub headers: Vec<KeyValue>,
    pub auth: Auth,
    pub body: RequestBody,
}

impl Request {
    pub fn new(id: impl Into<String>, file: impl Into<PathBuf>, method: Method, url: impl Into<String>) -> Self {
        let id = id.into();
        Self {
            name: default_name(&id).to_string(),
            id,
            file: file.into(),
            method,
            url: url.into(),
            query: Vec::new(),
            headers: Vec::new(),
            auth: Auth::default(),
            body: RequestBody::default(),
        }
    }

    /// True when the two would be written to the same file: blank table rows and the
    /// fields of auth kinds that are not selected do not count.
    pub fn same_content(&self, other: &Request) -> bool {
        self.id == other.id
            && self.name == other.name
            && self.method == other.method
            && self.url == other.url
            && non_blank(&self.query) == non_blank(&other.query)
            && non_blank(&self.headers) == non_blank(&other.headers)
            && self.auth.same_saved(&other.auth)
            && self.body == other.body
    }
}

/// The name shown when a file has no `name`: its file name.
pub fn default_name(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

fn non_blank(rows: &[KeyValue]) -> Vec<&KeyValue> {
    rows.iter().filter(|row| !row.is_blank()).collect()
}

/// Parse a request file. `id` and `file` say where it came from.
pub fn parse(id: &str, file: PathBuf, text: &str) -> Result<Request, String> {
    let map = yaml::parse_mapping(text)?;
    let mut request = Request::new(id, file, Method::Get, "");

    if let Some(name) = yaml::get_string(&map, "name")? {
        request.name = name;
    }
    if let Some(method) = yaml::get_string(&map, "method")? {
        request.method = Method::parse(&method);
    }
    request.url = yaml::get_string(&map, "url")?.unwrap_or_default();
    request.query = yaml::get_pairs(&map, "query")?;
    request.headers = yaml::get_pairs(&map, "headers")?;
    request.auth = parse_auth(&map)?;
    request.body = parse_body(&map)?;
    Ok(request)
}

fn parse_auth(map: &Mapping) -> Result<Auth, String> {
    let Some(auth) = yaml::get_mapping(map, "auth")? else { return Ok(Auth::default()) };
    let kind = match yaml::get_string(auth, "type")?.as_deref().unwrap_or("inherit") {
        "inherit" => AuthKind::Inherit,
        "none" => AuthKind::None,
        "bearer" => AuthKind::Bearer,
        "basic" => AuthKind::Basic,
        other => return Err(format!("auth type `{other}` is not supported yet")),
    };
    Ok(Auth {
        kind,
        token: yaml::get_string(auth, "token")?.unwrap_or_default(),
        username: yaml::get_string(auth, "username")?.unwrap_or_default(),
        password: yaml::get_string(auth, "password")?.unwrap_or_default(),
    })
}

fn parse_body(map: &Mapping) -> Result<RequestBody, String> {
    let Some(body) = yaml::get_mapping(map, "body")? else { return Ok(RequestBody::default()) };
    let kind = match yaml::get_string(body, "type")?.as_deref().unwrap_or("none") {
        "none" => BodyKind::None,
        "json" => BodyKind::Json,
        "text" => BodyKind::Text,
        "xml" => BodyKind::Xml,
        "form" => BodyKind::Form,
        other => return Err(format!("body type `{other}` is not supported yet")),
    };
    Ok(RequestBody { kind, content: yaml::get_string(body, "content")?.unwrap_or_default() })
}

/// Keys of a request file in the order they are written. Keys this module does not
/// manage (`description`, `variables`, ...) are listed so new keys land in the right
/// place around them; their values are always kept as they are.
pub(crate) const KEY_ORDER: [&str; 12] = [
    "name", "method", "url", "description", "query", "headers", "auth", "body", "variables", "options", "extract",
    "assert",
];

/// The YAML for each field this module manages, or `None` when the field is left out
/// because it holds the default.
pub(crate) fn field_values(request: &Request) -> Vec<(&'static str, Option<Value>)> {
    let name = (request.name != default_name(&request.id)).then(|| Value::from(request.name.clone()));
    let auth = match request.auth.kind {
        AuthKind::Inherit => None,
        kind => {
            let mut map = Mapping::new();
            map.insert("type".into(), kind.as_str().into());
            match kind {
                AuthKind::Bearer => {
                    map.insert("token".into(), request.auth.token.clone().into());
                }
                AuthKind::Basic => {
                    map.insert("username".into(), request.auth.username.clone().into());
                    map.insert("password".into(), request.auth.password.clone().into());
                }
                _ => {}
            }
            Some(Value::Mapping(map))
        }
    };
    let body = match request.body.kind {
        BodyKind::None => None,
        kind => {
            let mut map = Mapping::new();
            map.insert("type".into(), kind.as_str().into());
            map.insert("content".into(), request.body.content.clone().into());
            Some(Value::Mapping(map))
        }
    };
    vec![
        ("name", name),
        ("method", Some(request.method.as_str().into())),
        ("url", Some(request.url.clone().into())),
        ("query", yaml::pairs_value(&request.query)),
        ("headers", yaml::pairs_value(&request.headers)),
        ("auth", auth),
        ("body", body),
    ]
}

/// Whether field `key` differs between two parsed requests.
pub(crate) fn field_changed(key: &str, a: &Request, b: &Request) -> bool {
    match key {
        "name" => a.name != b.name,
        "method" => a.method != b.method,
        "url" => a.url != b.url,
        "query" => non_blank(&a.query) != non_blank(&b.query),
        "headers" => non_blank(&a.headers) != non_blank(&b.headers),
        "auth" => !a.auth.same_saved(&b.auth),
        "body" => a.body != b.body,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_full_request() {
        let text = r#"
name: Create user
method: post
url: /users
description: Creates a user.
query:
  notify: true
headers:
  - { name: X-One, value: "1" }
  - { name: X-Two, value: "2", enabled: false }
auth:
  type: bearer
  token: "{{ api_token }}"
body:
  type: json
  content: |
    { "a": 1 }
extract:
  user_id: body.id
"#;
        let request = parse("users/create-user", "f.yaml".into(), text).unwrap();
        assert_eq!(request.name, "Create user");
        assert_eq!(request.method, Method::Post);
        assert_eq!(request.query, vec![KeyValue::new("notify", "true")]);
        assert_eq!(request.headers[1], KeyValue { enabled: false, ..KeyValue::new("X-Two", "2") });
        assert_eq!(request.auth.kind, AuthKind::Bearer);
        assert_eq!(request.auth.token, "{{ api_token }}");
        assert_eq!(request.body, RequestBody { kind: BodyKind::Json, content: "{ \"a\": 1 }\n".into() });
    }

    #[test]
    fn defaults_for_an_empty_file() {
        let request = parse("auth/login", "f.yaml".into(), "").unwrap();
        assert_eq!(request.name, "login");
        assert_eq!(request.method, Method::Get);
        assert_eq!(request.auth.kind, AuthKind::Inherit);
        assert_eq!(request.body.kind, BodyKind::None);
    }

    #[test]
    fn rejects_bad_files() {
        assert!(parse("a", "f".into(), "<<<<<<< HEAD\nurl: /a\n=======\nurl: /b\n>>>>>>> x\n").unwrap_err().contains("conflict"));
        assert!(parse("a", "f".into(), "- a\n- b\n").is_err());
        assert!(parse("a", "f".into(), "url: [1, 2]\n").unwrap_err().contains("url"));
        assert!(parse("a", "f".into(), "body:\n  type: multipart\n").unwrap_err().contains("multipart"));
    }

    #[test]
    fn blank_rows_and_unselected_auth_do_not_count_as_edits() {
        let original = Request::new("a", "a.yaml", Method::Get, "/a");
        let mut edited = original.clone();
        edited.headers.push(KeyValue::default());
        edited.auth.token = "typed, then switched away".into();
        assert!(edited.same_content(&original));
        edited.headers.push(KeyValue::new("X", ""));
        assert!(!edited.same_content(&original));
    }

    #[test]
    fn custom_methods() {
        assert_eq!(Method::parse("purge"), Method::Custom("PURGE".into()));
        assert_eq!(Method::parse("Delete"), Method::Delete);
    }
}
