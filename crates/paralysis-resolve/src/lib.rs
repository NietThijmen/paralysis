//! The bridge from workspace requests to what the HTTP layer sends.
//!
//! [`prepare`] turns a request into an [`HttpRequest`]: it merges folder headers and
//! auth (root to leaf), resolves every `{{ variable }}`, joins relative URLs to
//! `defaults.base_url`, applies options over the workspace defaults and encodes the
//! body. [`execute`] then sends it, doing the round trips some auth kinds need (an
//! OAuth 2 token fetch, a Digest challenge). The GUI and the CLI both go through
//! these, so a request is sent the same way from either.

pub mod auth;
mod body;
pub mod chain;
pub mod cookies;

use std::fmt;
use std::sync::Arc;

use base64::Engine;
use indexmap::IndexMap;
use paralysis_history::{History, Outcome};
use paralysis_http::{Body, HttpClient, HttpRequest, HttpResponse, RequestOptions};
use paralysis_script::{Report, ScriptSource, Stage, TestResult};
use paralysis_vars::{Responses, Scope, StoredResponse, VarError};
use paralysis_workspace::{ApiKeyIn, Auth, AuthKind, CachedToken, KeyValue, Request, Workspace};

pub use auth::{DigestCredentials, OAuthPlan};
pub use body::guess_type;

/// Shown in place of secret values in history and logs.
pub const MASK: &str = "•••";

/// Why a request cannot be prepared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrepareError {
    /// A variable in `field` could not be resolved.
    Var { field: String, error: VarError },
    Invalid(String),
}

impl PrepareError {
    pub(crate) fn var(field: &str, error: VarError) -> Self {
        PrepareError::Var { field: field.to_string(), error }
    }

    /// The request whose stored response is missing, for "send it first?".
    pub fn needs_response(&self) -> Option<&str> {
        match self {
            PrepareError::Var { error: VarError::NeedsResponse { request }, .. } => Some(request),
            _ => None,
        }
    }
}

impl fmt::Display for PrepareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PrepareError::Var { field, error } => write!(f, "{error} (in {field})"),
            PrepareError::Invalid(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for PrepareError {}

/// Everything a request is resolved against.
#[derive(Clone)]
pub struct Context<'a> {
    pub workspace: &'a Workspace,
    pub request: &'a Request,
    pub environment: Option<&'a str>,
    /// Runtime values from `extract` and scripts.
    pub runtime: Option<&'a IndexMap<String, String>>,
    /// For `{{ response.<id>... }}`.
    pub responses: Option<Arc<dyn Responses>>,
    /// The environment's cookies; matching ones are sent unless the request sets a
    /// `Cookie` header itself.
    pub cookies: Option<&'a [paralysis_workspace::StoredCookie]>,
}

impl<'a> Context<'a> {
    pub fn new(workspace: &'a Workspace, request: &'a Request) -> Self {
        Self { workspace, request, environment: None, runtime: None, responses: None, cookies: None }
    }

    /// The variables of this request.
    pub fn scope(&self) -> Scope {
        let scope = Scope::for_request(self.workspace, self.request, self.environment, self.runtime);
        match &self.responses {
            Some(responses) => scope.with_responses(responses.clone()),
            None => scope,
        }
    }
}

/// Auth that needs a round trip while sending.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingAuth {
    None,
    Digest(DigestCredentials),
    OAuth2(OAuthPlan),
}

/// A request ready to send.
#[derive(Clone, Debug)]
pub struct Prepared {
    pub request_id: String,
    pub http: HttpRequest,
    pub auth: PendingAuth,
    /// Values to hide when the request is stored or shown.
    pub secrets: Vec<String>,
    /// Hide the whole `Authorization` header (its credentials came from secrets or a
    /// fetched token).
    pub mask_authorization: bool,
    pub environment: Option<String>,
    /// Folder and request scripts, root first.
    pub pre_scripts: Vec<ScriptSource>,
    pub post_scripts: Vec<ScriptSource>,
    /// The request's resolved variables, for scripts. Empty when it has none.
    pub variables: IndexMap<String, String>,
    /// `extract`: runtime variable name → response path.
    pub extract: Vec<(String, String)>,
    /// `assert` lines, and each with its variables resolved (or why that failed).
    pub asserts: Vec<(String, Result<String, String>)>,
}

impl Prepared {
    /// `request` with secret values replaced by [`MASK`].
    pub fn masked(&self, request: &HttpRequest) -> HttpRequest {
        mask(request, &self.secrets, self.mask_authorization)
    }
}

/// `request` with every value in `secrets` replaced by [`MASK`].
pub fn mask(request: &HttpRequest, secrets: &[String], hide_authorization: bool) -> HttpRequest {
    let hide = |text: &str| secrets.iter().filter(|s| !s.is_empty()).fold(text.to_string(), |text, s| text.replace(s.as_str(), MASK));
    let mut masked = request.clone();
    masked.url = hide(&masked.url);
    for (_, value) in &mut masked.query {
        *value = hide(value);
    }
    for (name, value) in &mut masked.headers {
        *value = if hide_authorization && name.eq_ignore_ascii_case("authorization") { MASK.into() } else { hide(value) };
    }
    if let Body::Bytes { data, .. } = &mut masked.body {
        if let Ok(text) = std::str::from_utf8(data) {
            let hidden = hide(text);
            if hidden != text {
                *data = hidden.into_bytes();
            }
        }
    }
    masked
}

fn enabled(rows: &[KeyValue]) -> impl Iterator<Item = &KeyValue> {
    rows.iter().filter(|row| row.enabled && !row.name.trim().is_empty())
}

/// The auth that applies: the request's, else the nearest folder's that is not
/// `inherit`.
pub fn effective_auth<'a>(workspace: &'a Workspace, request: &'a Request) -> (&'a Auth, Option<String>) {
    if request.auth.kind != AuthKind::Inherit {
        return (&request.auth, None);
    }
    workspace
        .folder_chain(&request.id)
        .into_iter()
        .rev()
        .find(|(_, settings)| settings.auth.kind != AuthKind::Inherit)
        .map_or((&request.auth, None), |(id, settings)| (&settings.auth, Some(id.to_string())))
}

fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn jar_header(jar: &[paralysis_workspace::StoredCookie], url: &str) -> Option<String> {
    cookies::header(jar, url, unix_now())
}

/// The `Set-Cookie` headers of a response (every hop), with the URL that sent each.
pub fn set_cookies(response: &HttpResponse) -> Vec<(String, String)> {
    let hops = response.redirects.iter().map(|hop| (hop.url.as_str(), &hop.headers));
    hops.chain(std::iter::once((response.url.as_str(), &response.headers)))
        .flat_map(|(url, headers)| {
            headers
                .iter()
                .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
                .map(move |(_, value)| (url.to_string(), value.clone()))
        })
        .collect()
}

/// Put cookies from [`set_cookies`] into `jar`, dropping expired ones.
pub fn store_cookies(jar: &mut Vec<paralysis_workspace::StoredCookie>, set: &[(String, String)]) {
    let now = unix_now();
    for (url, header) in set {
        cookies::store(jar, url, header, now);
    }
    cookies::prune(jar, now);
}

/// The history of `workspace`, with the limits from `history:` in `config.yaml`.
pub fn history(workspace: &Workspace) -> History {
    let settings = workspace.config.history;
    History::new(&workspace.dir).with_limits(settings.keep, usize::try_from(settings.max_body).unwrap_or(usize::MAX))
}

/// Resolve `ctx.request` into a request the HTTP layer can send.
pub fn prepare(ctx: &Context) -> Result<Prepared, PrepareError> {
    let scope = ctx.scope();
    let workspace = ctx.workspace;
    let request = ctx.request;
    let defaults = &workspace.config.defaults;
    let render = |field: &str, text: &str| scope.render(text).map_err(|error| PrepareError::var(field, error));

    // URL
    let url = render("url", request.url.trim())?;
    if url.trim().is_empty() {
        return Err(PrepareError::Invalid("The URL is empty".into()));
    }
    let url = path_params(url.trim(), &scope)?;
    let base_url = defaults.base_url.as_deref().map(|base| render("defaults.base_url", base)).transpose()?;
    let url = resolve_url(base_url.as_deref(), &url).ok_or_else(|| {
        PrepareError::Invalid("The URL is relative, but config.yaml has no defaults.base_url".into())
    })?;
    let mut http = HttpRequest::new(request.method.as_str(), url);

    // Query
    for row in enabled(&request.query) {
        http.query.push((render("query", row.name.trim())?, render(&format!("query {}", row.name.trim()), &row.value)?));
    }

    // Headers: the request's, then folders from the nearest up, then config defaults;
    // a name set closer to the request wins.
    let folders = workspace.folder_chain(&request.id);
    let layers = std::iter::once(&request.headers[..])
        .chain(folders.iter().rev().map(|(_, settings)| &settings.headers[..]))
        .chain(std::iter::once(&defaults.headers[..]));
    for (depth, rows) in layers.enumerate() {
        let already: Vec<String> = http.headers.iter().map(|(name, _)| name.to_ascii_lowercase()).collect();
        for row in enabled(rows) {
            let name = row.name.trim();
            if depth > 0 && already.contains(&name.to_ascii_lowercase()) {
                continue;
            }
            http.headers.push((name.to_string(), render(&format!("header {name}"), &row.value)?));
        }
    }

    // Auth
    let has_header = |http: &HttpRequest, name: &str| http.headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(name));
    let (auth, _) = effective_auth(workspace, request);
    let secrets_before = scope.secret_values().len();
    let mut pending = PendingAuth::None;
    let field = |name: &str| format!("auth {name}");
    match auth.kind {
        AuthKind::Inherit | AuthKind::None => {}
        _ if auth.kind != AuthKind::ApiKey && has_header(&http, "authorization") => {}
        AuthKind::Bearer => {
            let token = render(&field("token"), auth.token.trim())?;
            http.headers.push(("Authorization".into(), format!("Bearer {token}")));
        }
        AuthKind::Basic => {
            let credentials = format!("{}:{}", render(&field("username"), &auth.username)?, render(&field("password"), &auth.password)?);
            let encoded = base64::engine::general_purpose::STANDARD.encode(credentials);
            http.headers.push(("Authorization".into(), format!("Basic {encoded}")));
        }
        AuthKind::ApiKey => {
            let name = render(&field("name"), auth.key_name.trim())?;
            if name.is_empty() {
                return Err(PrepareError::Invalid("The API key has no header or parameter name".into()));
            }
            let value = render(&field("value"), &auth.key_value)?;
            match auth.key_in {
                ApiKeyIn::Header if !has_header(&http, &name) => http.headers.push((name, value)),
                ApiKeyIn::Header => {}
                ApiKeyIn::Query => http.query.push((name, value)),
            }
        }
        AuthKind::Digest => {
            pending = PendingAuth::Digest(DigestCredentials {
                username: render(&field("username"), &auth.username)?,
                password: render(&field("password"), &auth.password)?,
            });
        }
        AuthKind::OAuth2 => {
            let oauth = &auth.oauth;
            let token_url = render(&field("token_url"), oauth.token_url.trim())?;
            if token_url.is_empty() {
                return Err(PrepareError::Invalid("OAuth 2 needs a token URL".into()));
            }
            pending = PendingAuth::OAuth2(OAuthPlan {
                grant: oauth.grant,
                token_url,
                client_id: render(&field("client_id"), &oauth.client_id)?,
                client_secret: render(&field("client_secret"), &oauth.client_secret)?,
                scope: render(&field("scope"), &oauth.scope)?,
                username: render(&field("username"), &auth.username)?,
                password: render(&field("password"), &auth.password)?,
            });
        }
    }
    let mask_authorization = scope.secret_values().len() > secrets_before
        || matches!(pending, PendingAuth::OAuth2(_))
        || matches!(auth.kind, AuthKind::Basic);

    // Body and options
    http.body = body::encode(&request.body, &scope, workspace.project_dir())?;
    http.options = options(request, workspace);

    if let Some(jar) = ctx.cookies {
        let has_cookie = http.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("cookie"));
        if let Some(value) = jar_header(jar, &http.url).filter(|_| !has_cookie) {
            http.headers.push(("Cookie".into(), value));
        }
    }

    let pre_scripts = paralysis_script::collect(workspace, request, Stage::Pre).map_err(PrepareError::Invalid)?;
    let post_scripts = paralysis_script::collect(workspace, request, Stage::Post).map_err(PrepareError::Invalid)?;
    let variables = if pre_scripts.is_empty() && post_scripts.is_empty() {
        IndexMap::new()
    } else {
        scope.all().into_iter().filter_map(|(name, value)| Some((name, value.ok()?.value))).collect()
    };

    Ok(Prepared {
        request_id: request.id.clone(),
        http,
        auth: pending,
        secrets: scope.secret_values(),
        mask_authorization,
        environment: ctx.environment.map(str::to_string),
        pre_scripts,
        post_scripts,
        variables,
        extract: enabled(&request.extract).map(|row| (row.name.trim().to_string(), row.value.trim().to_string())).collect(),
        asserts: request
            .assert
            .iter()
            .map(|line| line.trim())
            .filter(|line| !line.is_empty())
            .map(|line| (line.to_string(), scope.render(line).map_err(|err| err.to_string())))
            .collect(),
    })
}

/// The request's options over `config.yaml`'s defaults, over the built-in defaults.
pub fn options(request: &Request, workspace: &Workspace) -> RequestOptions {
    let set = request.options.over(&workspace.config.defaults.options);
    let builtin = RequestOptions::default();
    RequestOptions {
        timeout: set.timeout.map_or(builtin.timeout, |t| (!t.is_zero()).then_some(t)),
        follow_redirects: set.follow_redirects.unwrap_or(builtin.follow_redirects),
        max_redirects: set.max_redirects.map_or(builtin.max_redirects, |n| n as usize),
        verify_tls: set.verify_tls.unwrap_or(builtin.verify_tls),
    }
}

/// Replace `:name` path segments with the variable `name`, when there is one.
fn path_params(url: &str, scope: &Scope) -> Result<String, PrepareError> {
    if !url.contains("/:") {
        return Ok(url.to_string());
    }
    let (before_query, query) = match url.find(['?', '#']) {
        Some(at) => url.split_at(at),
        None => (url, ""),
    };
    let segments: Vec<String> = before_query
        .split('/')
        .map(|segment| match segment.strip_prefix(':') {
            Some(name) if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') => {
                match scope.lookup(name) {
                    Ok(resolved) => Ok(resolved.value),
                    Err(VarError::Unknown { .. }) => Ok(segment.to_string()),
                    Err(error) => Err(PrepareError::var("url", error)),
                }
            }
            _ => Ok(segment.to_string()),
        })
        .collect::<Result<_, _>>()?;
    Ok(format!("{}{query}", segments.join("/")))
}

/// `None` when `url` is relative and there is no base URL to join it to.
fn resolve_url(base_url: Option<&str>, url: &str) -> Option<String> {
    let join = |sep: &str| base_url.filter(|b| !b.trim().is_empty()).map(|base| format!("{}{sep}{url}", base.trim().trim_end_matches('/')));
    if url.contains("://") {
        Some(url.to_string())
    } else if url.starts_with('/') {
        join("")
    } else if url.starts_with("localhost") || url.starts_with("127.") {
        Some(format!("http://{url}"))
    } else if url.split('/').next().is_some_and(|host| host.contains('.') && !host.starts_with('.')) {
        Some(format!("https://{url}"))
    } else {
        join("/")
    }
}

/// The result of sending a prepared request.
#[derive(Debug)]
pub struct Executed {
    /// The request as finally sent, auth included.
    pub sent: HttpRequest,
    /// `sent` with secrets hidden, for history and display.
    pub masked: HttpRequest,
    pub result: Result<HttpResponse, String>,
    /// A token fetched for OAuth 2, to cache under the given key.
    pub new_token: Option<(String, CachedToken)>,
    /// What scripts logged, tested and set, pre and post together.
    pub report: Report,
    /// A post-response script failed; the response is still there.
    pub script_error: Option<String>,
    /// The request's `assert` lines, checked against the response.
    pub asserts: Vec<TestResult>,
}

impl Executed {
    /// Asserts and script tests together.
    pub fn checks(&self) -> impl Iterator<Item = &TestResult> {
        self.asserts.iter().chain(&self.report.tests)
    }

    /// How many asserts and script tests failed, plus one for a failed post script.
    pub fn failed_checks(&self) -> usize {
        self.checks().filter(|check| !check.passed).count() + usize::from(self.script_error.is_some())
    }
}

/// Send `prepared`. `cached` is the token cached for its OAuth 2 plan, if any.
pub async fn execute(client: &HttpClient, prepared: &Prepared, cached: Option<CachedToken>) -> Executed {
    let mut http = prepared.http.clone();
    let mut new_token = None;
    let mut report = Report::default();
    let finish = |http: HttpRequest, result, new_token, report| Executed {
        masked: prepared.masked(&http),
        sent: http,
        result,
        new_token,
        report,
        script_error: None,
        asserts: Vec::new(),
    };

    let mut variables = prepared.variables.clone();
    let name = prepared.environment.as_deref();
    if !prepared.pre_scripts.is_empty() {
        let (pre, result) = paralysis_script::run_pre(&prepared.pre_scripts, &mut http, &paralysis_script::Environment { name, variables: &variables });
        variables.extend(pre.vars.clone());
        report = pre;
        if let Err(err) = result {
            return finish(http, Err(format!("Pre-request script {err}")), None, report);
        }
    }

    if let PendingAuth::OAuth2(plan) = &prepared.auth {
        let token = match cached.filter(auth::token_is_fresh) {
            Some(token) => token,
            None => {
                let mut token_request = plan.token_request();
                token_request.options = http.options.clone();
                let fetched = match client.send(&token_request).await {
                    Ok(response) => auth::parse_token_response(&response),
                    Err(err) => Err(err.to_string()),
                };
                match fetched {
                    Ok(token) => {
                        new_token = Some((plan.cache_key(), token.clone()));
                        token
                    }
                    Err(message) => return finish(http, Err(format!("OAuth 2 token: {message}")), None, report),
                }
            }
        };
        if !http.headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("authorization")) {
            http.headers.push(("Authorization".into(), format!("Bearer {}", token.access_token)));
        }
    }

    let mut result = client.send(&http).await.map_err(|err| err.to_string());

    if let (PendingAuth::Digest(credentials), Ok(response)) = (&prepared.auth, &result) {
        let challenge = response
            .headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case("www-authenticate"))
            .map(|(_, v)| v.as_str())
            .find(|v| v.trim_start().to_ascii_lowercase().starts_with("digest"));
        if let (401, Some(challenge)) = (response.status, challenge) {
            let uri = request_uri(&response.url);
            let cnonce = format!("{:016x}", fastrand::u64(..));
            let method = response.method.clone();
            if let Some(header) = auth::digest_authorization(challenge, credentials, &method, &uri, &cnonce) {
                http.headers.retain(|(n, _)| !n.eq_ignore_ascii_case("authorization"));
                http.headers.push(("Authorization".into(), header));
                result = client.send(&http).await.map_err(|err| err.to_string());
            }
        }
    }

    let mut asserts = Vec::new();
    if let Ok(response) = &result {
        if (200..300).contains(&response.status) && !prepared.extract.is_empty() {
            let (values, notes) = chain::extract(response, &prepared.extract);
            for (name, value) in values {
                variables.insert(name.clone(), value.clone());
                report.vars.insert(name, value);
            }
            report.logs.extend(notes);
        }
        asserts = prepared.asserts.iter().map(|(line, rendered)| chain::check(response, line, rendered)).collect();
    }

    let mut script_error = None;
    if let (false, Ok(response)) = (prepared.post_scripts.is_empty(), &result) {
        let (post, outcome) = paralysis_script::run_post(&prepared.post_scripts, &http, response, &paralysis_script::Environment { name, variables: &variables });
        report.logs.extend(post.logs);
        report.tests.extend(post.tests);
        report.vars.extend(post.vars);
        script_error = outcome.err().map(|err| format!("Post-response script {err}"));
    }

    let mut done = finish(http, result, new_token, report);
    done.script_error = script_error;
    done.asserts = asserts;
    if matches!(prepared.auth, PendingAuth::Digest(_)) {
        done.masked = mask(&done.sent, &prepared.secrets, true);
    }
    done
}

/// The path and query of an absolute URL: what Digest signs.
fn request_uri(url: &str) -> String {
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    let path = after_scheme.find('/').map_or("/", |at| &after_scheme[at..]);
    path.split('#').next().unwrap_or(path).to_string()
}

/// The newest stored responses, for `{{ response.<id>... }}`.
pub struct StoredResponses(pub History);

impl Responses for StoredResponses {
    fn latest(&self, request_id: &str) -> Option<StoredResponse> {
        let summaries = self.0.list(request_id).ok()?;
        let newest = summaries.iter().find(|summary| summary.status.is_some())?;
        match self.0.load(request_id, &newest.id).ok()?.outcome {
            Outcome::Response { response, .. } => Some(StoredResponse {
                status: response.status,
                headers: response.headers,
                body: response.body,
            }),
            Outcome::Failed { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Duration;

    use paralysis_workspace::{BodyKind, Method, OAuthGrant, RequestBody, TreeNode, DIR_NAME};

    use super::*;

    fn workspace(files: &[(&str, &str)]) -> (tempfile::TempDir, Workspace) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(DIR_NAME);
        fs::create_dir_all(root.join("requests")).unwrap();
        for (path, text) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let ws = Workspace::load(&root).unwrap();
        assert!(ws.problems.is_empty(), "{:?}", ws.problems);
        (temp, ws)
    }

    fn find(ws: &Workspace, id: &str) -> Request {
        match TreeNode::find(&ws.tree, id) {
            Some(TreeNode::Request(request)) => request.clone(),
            other => panic!("{other:?}"),
        }
    }

    fn prepare_in(ws: &Workspace, request: &Request, env: Option<&str>) -> Result<Prepared, PrepareError> {
        prepare(&Context { environment: env, ..Context::new(ws, request) })
    }

    fn header<'a>(http: &'a HttpRequest, name: &str) -> Option<&'a str> {
        http.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    #[test]
    fn resolves_urls() {
        let base = Some("https://api.test/");
        assert_eq!(resolve_url(base, "/users").unwrap(), "https://api.test/users");
        assert_eq!(resolve_url(base, "users").unwrap(), "https://api.test/users");
        assert_eq!(resolve_url(base, "http://x.test/a").unwrap(), "http://x.test/a");
        assert_eq!(resolve_url(base, "example.com/a").unwrap(), "https://example.com/a");
        assert_eq!(resolve_url(base, "localhost:8080/a").unwrap(), "http://localhost:8080/a");
        assert_eq!(resolve_url(base, "users/v1.2").unwrap(), "https://api.test/users/v1.2");
        assert_eq!(resolve_url(None, "/users"), None);
        assert_eq!(resolve_url(Some(""), "/users"), None);
        assert_eq!(resolve_url(None, "http://x.test/a").unwrap(), "http://x.test/a");
        assert_eq!(request_uri("https://h.test/a/b?c=1#x"), "/a/b?c=1");
        assert_eq!(request_uri("https://h.test"), "/");
    }

    #[test]
    fn resolves_variables_everywhere() {
        let (_t, ws) = workspace(&[
            ("config.yaml", "defaults:\n  base_url: '{{ base_url }}'\n  timeout: 5s\n  headers:\n    Accept: application/json\n"),
            ("environments/dev.yaml", "variables:\n  base_url: http://dev.test/v1\n  id: '42'\n  token: !secret\n"),
            ("local/secrets.yaml", "environments:\n  dev:\n    token: s3cret\n"),
            (
                "requests/users/get.yaml",
                "url: /users/:id\nquery:\n  q: '{{ id }}'\nheaders:\n  X-Token: '{{ token }}'\nbody:\n  type: json\n  content: '{\"t\": \"{{ token }}\"}'\noptions:\n  follow_redirects: false\n",
            ),
        ]);
        let request = find(&ws, "users/get");
        let prepared = prepare_in(&ws, &request, Some("dev")).unwrap();
        let http = &prepared.http;
        assert_eq!(http.url, "http://dev.test/v1/users/42");
        assert_eq!(http.query, [("q".to_string(), "42".to_string())]);
        assert_eq!(header(http, "x-token"), Some("s3cret"));
        assert_eq!(header(http, "accept"), Some("application/json"));
        assert_eq!(http.options.timeout, Some(Duration::from_secs(5)));
        assert!(!http.options.follow_redirects);

        let masked = prepared.masked(http);
        assert_eq!(header(&masked, "x-token"), Some(MASK));
        let Body::Bytes { data, .. } = &masked.body else { panic!() };
        assert_eq!(String::from_utf8_lossy(data), "{\"t\": \"•••\"}");

        let err = prepare_in(&ws, &request, None).unwrap_err();
        assert!(matches!(err, PrepareError::Var { error: VarError::Unknown { .. }, .. }), "{err}");
        assert!(err.to_string().contains("base_url"), "{err}");
    }

    #[test]
    fn folder_headers_and_auth_are_inherited() {
        let (_t, ws) = workspace(&[
            ("config.yaml", "defaults:\n  base_url: http://h.test\n  headers:\n    X-Level: config\n    X-Config: c\n"),
            ("requests/_folder.yaml", "headers:\n  X-Level: root\nauth:\n  type: bearer\n  token: root-token\n"),
            ("requests/admin/_folder.yaml", "headers:\n  X-Level: admin\n  X-Admin: a\nauth:\n  type: basic\n  username: u\n  password: p\n"),
            ("requests/admin/list.yaml", "url: /list\nheaders:\n  X-Level: request\n"),
            ("requests/admin/open.yaml", "url: /open\nauth:\n  type: none\n"),
            ("requests/health.yaml", "url: /health\n"),
        ]);
        let list = prepare_in(&ws, &find(&ws, "admin/list"), None).unwrap().http;
        assert_eq!(header(&list, "x-level"), Some("request"));
        assert_eq!(header(&list, "x-admin"), Some("a"));
        assert_eq!(header(&list, "x-config"), Some("c"));
        assert_eq!(list.headers.iter().filter(|(n, _)| n == "X-Level").count(), 1);
        assert_eq!(header(&list, "authorization"), Some("Basic dTpw"));

        let open = prepare_in(&ws, &find(&ws, "admin/open"), None).unwrap().http;
        assert_eq!(header(&open, "authorization"), None);
        let health = prepare_in(&ws, &find(&ws, "health"), None).unwrap().http;
        assert_eq!(header(&health, "authorization"), Some("Bearer root-token"));
        assert_eq!(header(&health, "x-level"), Some("root"));
    }

    #[test]
    fn api_key_digest_and_oauth() {
        let (_t, ws) = workspace(&[]);
        let mut request = Request::new("r", "", Method::Get, "http://h.test/a");
        request.auth = Auth { kind: AuthKind::ApiKey, key_name: "key".into(), key_value: "v".into(), key_in: ApiKeyIn::Query, ..Default::default() };
        assert_eq!(prepare_in(&ws, &request, None).unwrap().http.query, [("key".to_string(), "v".to_string())]);
        request.auth.key_in = ApiKeyIn::Header;
        assert_eq!(header(&prepare_in(&ws, &request, None).unwrap().http, "key"), Some("v"));

        request.auth = Auth { kind: AuthKind::Digest, username: "u".into(), password: "p".into(), ..Default::default() };
        let prepared = prepare_in(&ws, &request, None).unwrap();
        assert_eq!(prepared.auth, PendingAuth::Digest(DigestCredentials { username: "u".into(), password: "p".into() }));

        request.auth = Auth { kind: AuthKind::OAuth2, ..Default::default() };
        assert!(prepare_in(&ws, &request, None).is_err());
        request.auth.oauth.token_url = "https://auth.test/token".into();
        request.auth.oauth.grant = OAuthGrant::ClientCredentials;
        let prepared = prepare_in(&ws, &request, None).unwrap();
        assert!(matches!(prepared.auth, PendingAuth::OAuth2(_)));
        assert!(prepared.mask_authorization);
    }

    #[test]
    fn an_authorization_header_wins() {
        let (_t, ws) = workspace(&[]);
        let mut request = Request::new("r", "", Method::Get, "http://h.test/");
        request.auth = Auth::basic("user", "passwd");
        assert_eq!(header(&prepare_in(&ws, &request, None).unwrap().http, "authorization"), Some("Basic dXNlcjpwYXNzd2Q="));
        request.headers.push(KeyValue::new("authorization", "Custom x"));
        let http = prepare_in(&ws, &request, None).unwrap().http;
        assert_eq!(http.headers.len(), 1);
        assert_eq!(http.headers[0].1, "Custom x");
    }

    #[test]
    fn bodies_and_empty_urls() {
        let (_t, ws) = workspace(&[]);
        let mut request = Request::new("r", "", Method::Post, "http://h.test/");
        request.body = RequestBody::text(BodyKind::Form, "a=1");
        let Body::Bytes { content_type, data } = prepare_in(&ws, &request, None).unwrap().http.body else { panic!() };
        assert_eq!((content_type.as_deref(), &data[..]), (Some("application/x-www-form-urlencoded"), &b"a=1"[..]));
        request.url = "  ".into();
        assert_eq!(prepare_in(&ws, &request, None).unwrap_err(), PrepareError::Invalid("The URL is empty".into()));
    }

    #[test]
    fn stored_responses_feed_response_variables() {
        let (_t, ws) = workspace(&[]);
        let history = History::new(&ws.dir);
        let response = HttpResponse {
            status: 200,
            reason: None,
            version: "HTTP/1.1".into(),
            url: "http://h.test/login".into(),
            method: "POST".into(),
            headers: vec![],
            body: br#"{"token":"abc"}"#.to_vec(),
            remote_addr: None,
            resolved: vec![],
            redirects: vec![],
            timing: Default::default(),
        };
        let entry = paralysis_history::Entry::response(
            std::time::SystemTime::now(),
            None,
            HttpRequest::new("POST", "http://h.test/login"),
            response,
        );
        history.record("auth/login", &entry).unwrap();
        let request = Request::new("me", "", Method::Get, "http://h.test/me?t={{ response.auth/login.body.token }}");
        let ctx = Context { responses: Some(Arc::new(StoredResponses(history))), ..Context::new(&ws, &request) };
        assert_eq!(prepare(&ctx).unwrap().http.url, "http://h.test/me?t=abc");
        let missing = Request::new("me", "", Method::Get, "http://h.test/{{ response.nope.status }}");
        assert_eq!(prepare(&Context { request: &missing, ..ctx }).unwrap_err().needs_response(), Some("nope"));
    }
}
