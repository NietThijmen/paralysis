//! The request model and its YAML form (`requests/**/*.yaml`).

use std::path::PathBuf;

use serde_yaml_ng::value::{Tag, TaggedValue};
use serde_yaml_ng::{Mapping, Value};

use crate::options::Options;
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

/// One row of a query, header, variable or extract table.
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

// ---------------------------------------------------------------------------------
// Body

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BodyKind {
    #[default]
    None,
    Json,
    Text,
    Xml,
    /// `application/x-www-form-urlencoded`, written as `name=value` lines.
    Form,
    /// `multipart/form-data`: text fields and files, in [`RequestBody::parts`].
    Multipart,
    /// The bytes of a file, path relative to the workspace, in [`RequestBody::file`].
    File,
    /// A GraphQL query in `content` and its variables (JSON) in `variables`.
    GraphQl,
}

impl BodyKind {
    pub const ALL: [BodyKind; 8] = [
        BodyKind::None,
        BodyKind::Json,
        BodyKind::Text,
        BodyKind::Xml,
        BodyKind::Form,
        BodyKind::Multipart,
        BodyKind::File,
        BodyKind::GraphQl,
    ];

    pub fn label(self) -> &'static str {
        match self {
            BodyKind::None => "None",
            BodyKind::Json => "JSON",
            BodyKind::Text => "Text",
            BodyKind::Xml => "XML",
            BodyKind::Form => "Form",
            BodyKind::Multipart => "Multipart",
            BodyKind::File => "File",
            BodyKind::GraphQl => "GraphQL",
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
            BodyKind::Multipart => "multipart",
            BodyKind::File => "file",
            BodyKind::GraphQl => "graphql",
        }
    }

    fn parse(text: &str) -> Result<BodyKind, String> {
        BodyKind::ALL
            .into_iter()
            .find(|kind| kind.as_str() == text)
            .ok_or_else(|| format!("unknown body type `{text}`"))
    }

    /// The content type of the simple kinds. Multipart needs a boundary and a file
    /// body may set its own, so those are decided when the request is built.
    pub fn content_type(self) -> Option<&'static str> {
        match self {
            BodyKind::None | BodyKind::Multipart | BodyKind::File => None,
            BodyKind::Json | BodyKind::GraphQl => Some("application/json"),
            BodyKind::Text => Some("text/plain; charset=utf-8"),
            BodyKind::Xml => Some("application/xml"),
            BodyKind::Form => Some("application/x-www-form-urlencoded"),
        }
    }

    /// Whether the body is edited as text in `content`.
    pub fn has_text(self) -> bool {
        matches!(self, BodyKind::Json | BodyKind::Text | BodyKind::Xml | BodyKind::Form | BodyKind::GraphQl)
    }
}

/// One field of a multipart body: text, or a file when `file` is set.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FormPart {
    pub name: String,
    /// The text, or the file's path relative to the workspace when `file` is true.
    pub value: String,
    pub file: bool,
    /// Optional; files default to a type guessed from the extension.
    pub content_type: String,
    pub enabled: bool,
}

impl FormPart {
    pub fn text(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self { name: name.into(), value: value.into(), enabled: true, ..Default::default() }
    }

    pub fn file(name: impl Into<String>, path: impl Into<String>) -> Self {
        Self { name: name.into(), value: path.into(), file: true, enabled: true, ..Default::default() }
    }

    fn is_blank(&self) -> bool {
        self.name.trim().is_empty() && self.value.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RequestBody {
    pub kind: BodyKind,
    /// The text of json, text, xml and form bodies, and the query of a GraphQL body.
    pub content: String,
    /// GraphQL variables, as JSON text.
    pub variables: String,
    pub parts: Vec<FormPart>,
    /// The path of a file body, relative to the workspace.
    pub file: String,
    /// Content type of a file body; guessed from the extension when empty.
    pub content_type: String,
}

impl RequestBody {
    pub fn text(kind: BodyKind, content: impl Into<String>) -> Self {
        Self { kind, content: content.into(), ..Default::default() }
    }

    /// True when the fields that the selected kind writes are the same.
    pub fn same_saved(&self, other: &RequestBody) -> bool {
        let parts = |body: &RequestBody| body.parts.iter().filter(|p| !p.is_blank()).cloned().collect::<Vec<_>>();
        self.kind == other.kind
            && match self.kind {
                BodyKind::None => true,
                BodyKind::Json | BodyKind::Text | BodyKind::Xml | BodyKind::Form => self.content == other.content,
                BodyKind::GraphQl => self.content == other.content && self.variables == other.variables,
                BodyKind::Multipart => parts(self) == parts(other),
                BodyKind::File => self.file == other.file && self.content_type == other.content_type,
            }
    }
}

fn parse_body(map: &Mapping) -> Result<RequestBody, String> {
    let Some(body) = yaml::get_mapping(map, "body")? else { return Ok(RequestBody::default()) };
    let kind = BodyKind::parse(yaml::get_string(body, "type")?.as_deref().unwrap_or("none"))?;
    let mut parsed = RequestBody { kind, ..Default::default() };
    match kind {
        BodyKind::None => {}
        BodyKind::GraphQl => {
            parsed.content = yaml::get_string(body, "query")?.unwrap_or_default();
            parsed.variables = yaml::get_string(body, "variables")?.unwrap_or_default();
        }
        BodyKind::File => {
            parsed.file = yaml::get_string(body, "path")?.unwrap_or_default();
            parsed.content_type = yaml::get_string(body, "content_type")?.unwrap_or_default();
        }
        BodyKind::Multipart => parsed.parts = parse_parts(body)?,
        _ => parsed.content = yaml::get_string(body, "content")?.unwrap_or_default(),
    }
    Ok(parsed)
}

fn parse_parts(body: &Mapping) -> Result<Vec<FormPart>, String> {
    let rows = match body.get("parts") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Sequence(rows)) => rows,
        Some(_) => return Err("`body.parts` must be a list of `{ name, value }` or `{ name, file }`".into()),
    };
    rows.iter()
        .map(|row| {
            let Value::Mapping(row) = row else { return Err("each entry of `body.parts` must be a mapping".into()) };
            let name = yaml::get_string(row, "name")?.unwrap_or_default();
            let mut part = match yaml::get_string(row, "file")? {
                Some(path) => FormPart::file(name, path),
                None => FormPart::text(name, yaml::get_string(row, "value")?.unwrap_or_default()),
            };
            part.content_type = yaml::get_string(row, "content_type")?.unwrap_or_default();
            part.enabled = crate::options::get_bool(row, "enabled")?.unwrap_or(true);
            Ok(part)
        })
        .collect()
}

fn body_value(body: &RequestBody) -> Option<Value> {
    let mut map = Mapping::new();
    map.insert("type".into(), body.kind.as_str().into());
    match body.kind {
        BodyKind::None => return None,
        BodyKind::GraphQl => {
            map.insert("query".into(), body.content.clone().into());
            if !body.variables.trim().is_empty() {
                map.insert("variables".into(), body.variables.clone().into());
            }
        }
        BodyKind::File => {
            map.insert("path".into(), body.file.clone().into());
            if !body.content_type.is_empty() {
                map.insert("content_type".into(), body.content_type.clone().into());
            }
        }
        BodyKind::Multipart => {
            let parts = body
                .parts
                .iter()
                .filter(|part| !part.is_blank())
                .map(|part| {
                    let mut row = Mapping::new();
                    row.insert("name".into(), part.name.clone().into());
                    row.insert(if part.file { "file" } else { "value" }.into(), part.value.clone().into());
                    if !part.content_type.is_empty() {
                        row.insert("content_type".into(), part.content_type.clone().into());
                    }
                    if !part.enabled {
                        row.insert("enabled".into(), false.into());
                    }
                    Value::Mapping(row)
                })
                .collect();
            map.insert("parts".into(), Value::Sequence(parts));
        }
        _ => {
            map.insert("content".into(), body.content.clone().into());
        }
    }
    Some(Value::Mapping(map))
}

// ---------------------------------------------------------------------------------
// Auth

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AuthKind {
    /// Use the enclosing folder's auth. The default when a file has no `auth`.
    #[default]
    Inherit,
    None,
    Bearer,
    Basic,
    /// A key sent as a header or a query parameter.
    ApiKey,
    /// HTTP Digest: the challenge from a first 401 is answered with a second request.
    Digest,
    /// OAuth 2.0: a token is fetched from `token_url` and sent as a bearer token.
    OAuth2,
}

impl AuthKind {
    pub const ALL: [AuthKind; 7] = [
        AuthKind::Inherit,
        AuthKind::None,
        AuthKind::Bearer,
        AuthKind::Basic,
        AuthKind::ApiKey,
        AuthKind::Digest,
        AuthKind::OAuth2,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AuthKind::Inherit => "Inherit",
            AuthKind::None => "None",
            AuthKind::Bearer => "Bearer",
            AuthKind::Basic => "Basic",
            AuthKind::ApiKey => "API key",
            AuthKind::Digest => "Digest",
            AuthKind::OAuth2 => "OAuth 2",
        }
    }

    /// The `auth.type` value in a request file.
    pub fn as_str(self) -> &'static str {
        match self {
            AuthKind::Inherit => "inherit",
            AuthKind::None => "none",
            AuthKind::Bearer => "bearer",
            AuthKind::Basic => "basic",
            AuthKind::ApiKey => "api_key",
            AuthKind::Digest => "digest",
            AuthKind::OAuth2 => "oauth2",
        }
    }

    fn parse(text: &str) -> Result<AuthKind, String> {
        AuthKind::ALL.into_iter().find(|kind| kind.as_str() == text).ok_or_else(|| format!("unknown auth type `{text}`"))
    }

    /// Whether this kind sends credentials (anything but inherit and none).
    pub fn is_set(self) -> bool {
        !matches!(self, AuthKind::Inherit | AuthKind::None)
    }
}

/// Where an API key goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ApiKeyIn {
    #[default]
    Header,
    Query,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OAuthGrant {
    #[default]
    ClientCredentials,
    /// The resource owner password grant; uses [`Auth::username`] and [`Auth::password`].
    Password,
}

impl OAuthGrant {
    pub const ALL: [OAuthGrant; 2] = [OAuthGrant::ClientCredentials, OAuthGrant::Password];

    pub fn as_str(self) -> &'static str {
        match self {
            OAuthGrant::ClientCredentials => "client_credentials",
            OAuthGrant::Password => "password",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            OAuthGrant::ClientCredentials => "Client credentials",
            OAuthGrant::Password => "Password",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OAuth2 {
    pub grant: OAuthGrant,
    pub token_url: String,
    pub client_id: String,
    pub client_secret: String,
    pub scope: String,
}

/// Auth settings. Only the fields the selected kind uses are saved; the rest keep what
/// was typed so switching kinds back and forth loses nothing in the editor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Auth {
    pub kind: AuthKind,
    pub token: String,
    pub username: String,
    pub password: String,
    /// API key: the header or query parameter name.
    pub key_name: String,
    pub key_value: String,
    pub key_in: ApiKeyIn,
    pub oauth: OAuth2,
}

impl Auth {
    pub fn bearer(token: impl Into<String>) -> Self {
        Self { kind: AuthKind::Bearer, token: token.into(), ..Default::default() }
    }

    pub fn basic(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self { kind: AuthKind::Basic, username: username.into(), password: password.into(), ..Default::default() }
    }

    /// True when the fields that the selected kind saves are the same.
    pub fn same_saved(&self, other: &Auth) -> bool {
        self.kind == other.kind
            && match self.kind {
                AuthKind::Inherit | AuthKind::None => true,
                AuthKind::Bearer => self.token == other.token,
                AuthKind::Basic | AuthKind::Digest => {
                    self.username == other.username && self.password == other.password
                }
                AuthKind::ApiKey => {
                    self.key_name == other.key_name && self.key_value == other.key_value && self.key_in == other.key_in
                }
                AuthKind::OAuth2 => {
                    self.oauth == other.oauth
                        && (self.oauth.grant != OAuthGrant::Password
                            || (self.username == other.username && self.password == other.password))
                }
            }
    }
}

pub(crate) fn parse_auth(map: &Mapping) -> Result<Auth, String> {
    let Some(auth) = yaml::get_mapping(map, "auth")? else { return Ok(Auth::default()) };
    let text = |key: &str| -> Result<String, String> { Ok(yaml::get_string(auth, key)?.unwrap_or_default()) };
    let kind = AuthKind::parse(yaml::get_string(auth, "type")?.as_deref().unwrap_or("inherit"))?;
    let mut parsed = Auth { kind, ..Default::default() };
    match kind {
        AuthKind::Inherit | AuthKind::None => {}
        AuthKind::Bearer => parsed.token = text("token")?,
        AuthKind::Basic | AuthKind::Digest => {
            parsed.username = text("username")?;
            parsed.password = text("password")?;
        }
        AuthKind::ApiKey => {
            parsed.key_name = text("name")?;
            parsed.key_value = text("value")?;
            parsed.key_in = match yaml::get_string(auth, "in")?.as_deref() {
                None | Some("header") => ApiKeyIn::Header,
                Some("query") => ApiKeyIn::Query,
                Some(other) => return Err(format!("`auth.in` must be header or query, not `{other}`")),
            };
        }
        AuthKind::OAuth2 => {
            parsed.oauth = OAuth2 {
                grant: match yaml::get_string(auth, "grant")?.as_deref() {
                    None | Some("client_credentials") => OAuthGrant::ClientCredentials,
                    Some("password") => OAuthGrant::Password,
                    Some(other) => {
                        return Err(format!("`auth.grant` must be client_credentials or password, not `{other}`"))
                    }
                },
                token_url: text("token_url")?,
                client_id: text("client_id")?,
                client_secret: text("client_secret")?,
                scope: text("scope")?,
            };
            parsed.username = text("username")?;
            parsed.password = text("password")?;
        }
    }
    Ok(parsed)
}

pub(crate) fn auth_value(auth: &Auth) -> Option<Value> {
    if auth.kind == AuthKind::Inherit {
        return None;
    }
    let mut map = Mapping::new();
    let mut put = |key: &str, value: &str| {
        map.insert(key.into(), value.into());
    };
    put("type", auth.kind.as_str());
    match auth.kind {
        AuthKind::Inherit | AuthKind::None => {}
        AuthKind::Bearer => put("token", &auth.token),
        AuthKind::Basic | AuthKind::Digest => {
            put("username", &auth.username);
            put("password", &auth.password);
        }
        AuthKind::ApiKey => {
            put("name", &auth.key_name);
            put("value", &auth.key_value);
            if auth.key_in == ApiKeyIn::Query {
                put("in", "query");
            }
        }
        AuthKind::OAuth2 => {
            let oauth = &auth.oauth;
            put("grant", oauth.grant.as_str());
            put("token_url", &oauth.token_url);
            put("client_id", &oauth.client_id);
            if !oauth.client_secret.is_empty() {
                put("client_secret", &oauth.client_secret);
            }
            if !oauth.scope.is_empty() {
                put("scope", &oauth.scope);
            }
            if oauth.grant == OAuthGrant::Password {
                put("username", &auth.username);
                put("password", &auth.password);
            }
        }
    }
    Some(Value::Mapping(map))
}

// ---------------------------------------------------------------------------------
// Scripts

/// A rhai script: written in the file, or kept in its own file (`!file path.rhai`,
/// relative to the `.paralysis/` folder).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Script {
    Inline(String),
    File(String),
}

impl Script {
    fn parse(value: &Value, key: &str) -> Result<Option<Script>, String> {
        match value {
            Value::Null => Ok(None),
            Value::String(text) => Ok((!text.trim().is_empty()).then(|| Script::Inline(text.clone()))),
            Value::Tagged(tagged) if tagged.tag == "file" => match &tagged.value {
                Value::String(path) => Ok(Some(Script::File(path.clone()))),
                _ => Err(format!("`scripts.{key}: !file` needs a path")),
            },
            _ => Err(format!("`scripts.{key}` must be script text or `!file path.rhai`")),
        }
    }

    fn to_value(&self) -> Value {
        match self {
            Script::Inline(text) => text.clone().into(),
            Script::File(path) => {
                Value::Tagged(Box::new(TaggedValue { tag: Tag::new("file"), value: path.clone().into() }))
            }
        }
    }
}

/// Scripts run before a request is sent (`pre`) and after its response (`post`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scripts {
    pub pre: Option<Script>,
    pub post: Option<Script>,
}

impl Scripts {
    pub fn is_empty(&self) -> bool {
        self.pre.is_none() && self.post.is_none()
    }
}

pub(crate) fn parse_scripts(map: &Mapping) -> Result<Scripts, String> {
    let Some(scripts) = yaml::get_mapping(map, "scripts")? else { return Ok(Scripts::default()) };
    let get = |key: &str| scripts.get(key).map_or(Ok(None), |value| Script::parse(value, key));
    Ok(Scripts { pre: get("pre")?, post: get("post")? })
}

pub(crate) fn scripts_value(scripts: &Scripts) -> Option<Value> {
    if scripts.is_empty() {
        return None;
    }
    let mut map = Mapping::new();
    if let Some(pre) = &scripts.pre {
        map.insert("pre".into(), pre.to_value());
    }
    if let Some(post) = &scripts.post {
        map.insert("post".into(), post.to_value());
    }
    Some(Value::Mapping(map))
}

// ---------------------------------------------------------------------------------
// Request

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// Path relative to `requests/` without the extension, e.g. `users/get-user`.
    pub id: String,
    /// The file it was loaded from or is saved to.
    pub file: PathBuf,
    pub name: String,
    pub method: Method,
    pub url: String,
    pub description: String,
    pub query: Vec<KeyValue>,
    pub headers: Vec<KeyValue>,
    pub auth: Auth,
    pub body: RequestBody,
    /// Variables for this request only; they override environments and folders.
    pub variables: Vec<KeyValue>,
    pub options: Options,
    /// Runtime variables to set from a successful response: name → `body.path`,
    /// `headers.Name`, `status` or `cookies.name`.
    pub extract: Vec<KeyValue>,
    /// Checks such as `status == 201`, shown as pass/fail.
    pub assert: Vec<String>,
    pub scripts: Scripts,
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
            description: String::new(),
            query: Vec::new(),
            headers: Vec::new(),
            auth: Auth::default(),
            body: RequestBody::default(),
            variables: Vec::new(),
            options: Options::default(),
            extract: Vec::new(),
            assert: Vec::new(),
            scripts: Scripts::default(),
        }
    }

    /// True when the two would be written to the same file: blank table rows and the
    /// fields of auth and body kinds that are not selected do not count.
    pub fn same_content(&self, other: &Request) -> bool {
        self.id == other.id && KEY_ORDER.iter().all(|key| !field_changed(key, self, other))
    }
}

/// The name shown when a file has no `name`: its file name.
pub fn default_name(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

fn non_blank(rows: &[KeyValue]) -> Vec<&KeyValue> {
    rows.iter().filter(|row| !row.is_blank()).collect()
}

fn non_blank_lines(lines: &[String]) -> Vec<&str> {
    lines.iter().map(|line| line.trim()).filter(|line| !line.is_empty()).collect()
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
    request.description = yaml::get_string(&map, "description")?.unwrap_or_default();
    request.query = yaml::get_pairs(&map, "query")?;
    request.headers = yaml::get_pairs(&map, "headers")?;
    request.auth = parse_auth(&map)?;
    request.body = parse_body(&map)?;
    request.variables = yaml::get_pairs(&map, "variables")?;
    if let Some(options) = yaml::get_mapping(&map, "options")? {
        request.options = Options::parse(options)?;
    }
    request.extract = yaml::get_pairs(&map, "extract")?;
    request.assert = yaml::get_string_list(&map, "assert")?;
    request.scripts = parse_scripts(&map)?;
    Ok(request)
}

/// Keys of a request file in the order they are written.
pub(crate) const KEY_ORDER: [&str; 13] = [
    "name",
    "method",
    "url",
    "description",
    "query",
    "headers",
    "auth",
    "body",
    "variables",
    "options",
    "extract",
    "assert",
    "scripts",
];

/// The YAML for each field, or `None` when the field is left out because it holds the
/// default.
pub(crate) fn field_values(request: &Request) -> Vec<(&'static str, Option<Value>)> {
    let name = (request.name != default_name(&request.id)).then(|| Value::from(request.name.clone()));
    let description = (!request.description.trim().is_empty()).then(|| Value::from(request.description.clone()));
    let assert = non_blank_lines(&request.assert);
    let assert = (!assert.is_empty()).then(|| Value::Sequence(assert.into_iter().map(Value::from).collect()));
    vec![
        ("name", name),
        ("method", Some(request.method.as_str().into())),
        ("url", Some(request.url.clone().into())),
        ("description", description),
        ("query", yaml::pairs_value(&request.query)),
        ("headers", yaml::pairs_value(&request.headers)),
        ("auth", auth_value(&request.auth)),
        ("body", body_value(&request.body)),
        ("variables", yaml::pairs_value(&request.variables)),
        ("options", request.options.to_value()),
        ("extract", yaml::pairs_value(&request.extract)),
        ("assert", assert),
        ("scripts", scripts_value(&request.scripts)),
    ]
}

/// Whether field `key` differs between two parsed requests.
pub(crate) fn field_changed(key: &str, a: &Request, b: &Request) -> bool {
    match key {
        "name" => a.name != b.name,
        "method" => a.method != b.method,
        "url" => a.url != b.url,
        "description" => a.description.trim() != b.description.trim(),
        "query" => non_blank(&a.query) != non_blank(&b.query),
        "headers" => non_blank(&a.headers) != non_blank(&b.headers),
        "auth" => !a.auth.same_saved(&b.auth),
        "body" => !a.body.same_saved(&b.body),
        "variables" => non_blank(&a.variables) != non_blank(&b.variables),
        "options" => a.options != b.options,
        "extract" => non_blank(&a.extract) != non_blank(&b.extract),
        "assert" => non_blank_lines(&a.assert) != non_blank_lines(&b.assert),
        "scripts" => a.scripts != b.scripts,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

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
variables:
  role: admin
options:
  timeout: 10s
  follow_redirects: false
extract:
  user_id: body.id
assert:
  - status == 201
scripts:
  pre: |
    request.headers["X"] = "1";
  post: !file scripts/check.rhai
"#;
        let request = parse("users/create-user", "f.yaml".into(), text).unwrap();
        assert_eq!(request.name, "Create user");
        assert_eq!(request.method, Method::Post);
        assert_eq!(request.description, "Creates a user.");
        assert_eq!(request.query, vec![KeyValue::new("notify", "true")]);
        assert_eq!(request.headers[1], KeyValue { enabled: false, ..KeyValue::new("X-Two", "2") });
        assert_eq!(request.auth, Auth::bearer("{{ api_token }}"));
        assert_eq!(request.body, RequestBody::text(BodyKind::Json, "{ \"a\": 1 }\n"));
        assert_eq!(request.variables, vec![KeyValue::new("role", "admin")]);
        assert_eq!(request.options.timeout, Some(Duration::from_secs(10)));
        assert_eq!(request.options.follow_redirects, Some(false));
        assert_eq!(request.extract, vec![KeyValue::new("user_id", "body.id")]);
        assert_eq!(request.assert, vec!["status == 201"]);
        assert_eq!(request.scripts.pre, Some(Script::Inline("request.headers[\"X\"] = \"1\";\n".into())));
        assert_eq!(request.scripts.post, Some(Script::File("scripts/check.rhai".into())));
    }

    #[test]
    fn parses_every_auth_kind() {
        let auth = |text: &str| parse("a", "f".into(), text).unwrap().auth;
        let key = auth("auth: { type: api_key, name: X-Key, value: k, in: query }\n");
        assert_eq!((key.kind, key.key_name.as_str(), key.key_value.as_str(), key.key_in), (AuthKind::ApiKey, "X-Key", "k", ApiKeyIn::Query));
        let digest = auth("auth: { type: digest, username: u, password: p }\n");
        assert_eq!((digest.kind, digest.username.as_str()), (AuthKind::Digest, "u"));
        let oauth = auth("auth:\n  type: oauth2\n  grant: password\n  token_url: https://t\n  client_id: c\n  username: u\n  password: p\n");
        assert_eq!(oauth.oauth.grant, OAuthGrant::Password);
        assert_eq!(oauth.oauth.token_url, "https://t");
        assert_eq!(oauth.username, "u");
        assert!(parse("a", "f".into(), "auth: { type: kerberos }\n").unwrap_err().contains("kerberos"));
    }

    #[test]
    fn parses_every_body_kind() {
        let body = |text: &str| parse("a", "f".into(), text).unwrap().body;
        let multipart = body("body:\n  type: multipart\n  parts:\n    - { name: a, value: '1' }\n    - { name: f, file: data/x.png, content_type: image/png }\n");
        assert_eq!(multipart.parts[0], FormPart::text("a", "1"));
        assert_eq!(multipart.parts[1], FormPart { content_type: "image/png".into(), ..FormPart::file("f", "data/x.png") });
        let file = body("body: { type: file, path: data/x.bin }\n");
        assert_eq!((file.kind, file.file.as_str()), (BodyKind::File, "data/x.bin"));
        let graphql = body("body:\n  type: graphql\n  query: '{ me { id } }'\n  variables: '{\"a\": 1}'\n");
        assert_eq!((graphql.content.as_str(), graphql.variables.as_str()), ("{ me { id } }", "{\"a\": 1}"));
    }

    #[test]
    fn writes_and_reads_back_every_field() {
        let mut request = Request::new("a/b", "f", Method::Post, "/x");
        request.description = "Line one\nLine two\n".into();
        request.auth = Auth { kind: AuthKind::ApiKey, key_name: "K".into(), key_value: "v".into(), key_in: ApiKeyIn::Query, ..Default::default() };
        request.body = RequestBody { kind: BodyKind::Multipart, parts: vec![FormPart::text("a", "1"), FormPart::file("f", "x.png")], ..Default::default() };
        request.variables = vec![KeyValue::new("v", "1")];
        request.options.timeout = Some(Duration::from_millis(500));
        request.extract = vec![KeyValue::new("id", "body.id")];
        request.assert = vec!["status == 200".into()];
        request.scripts.post = Some(Script::File("s.rhai".into()));
        let text = crate::writer::render(&request, None).unwrap();
        assert!(text.contains("post: !file s.rhai"), "{text}");
        assert!(text.contains("timeout: 500ms"), "{text}");
        assert!(parse("a/b", "f".into(), &text).unwrap().same_content(&request), "{text}");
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
        assert!(parse("a", "f".into(), "body:\n  type: protobuf\n").unwrap_err().contains("protobuf"));
        assert!(parse("a", "f".into(), "options:\n  timeout: soon\n").unwrap_err().contains("timeout"));
        assert!(parse("a", "f".into(), "scripts:\n  pre: [1]\n").unwrap_err().contains("scripts.pre"));
    }

    #[test]
    fn blank_rows_and_unselected_auth_do_not_count_as_edits() {
        let original = Request::new("a", "a.yaml", Method::Get, "/a");
        let mut edited = original.clone();
        edited.headers.push(KeyValue::default());
        edited.auth.token = "typed, then switched away".into();
        edited.body.content = "typed, then switched away".into();
        edited.assert.push("  ".into());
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
