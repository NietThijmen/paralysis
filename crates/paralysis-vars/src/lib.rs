//! Variable resolution: `{{ name }}` in URLs, headers, bodies and auth.
//!
//! A [`Scope`] holds the variable layers that apply to one request, from lowest to
//! highest priority:
//!
//! 1. `config.yaml` → `variables`
//! 2. the active environment
//! 3. `_folder.yaml` → `variables`, from the root folder down to the request's folder
//! 4. the request's own `variables`
//! 5. `local/secrets.yaml` → `global`, then `environments.<active>`
//! 6. runtime values set by `extract` and scripts
//!
//! Besides names there are built-ins: `{{ env.NAME }}` (the OS environment),
//! `{{ $uuid }}`, `{{ $timestamp }}`, `{{ $isoTimestamp }}`, `{{ $randomInt }}`, and
//! `{{ response.<request-id>.body.<path> }}` (also `.headers.<name>` and `.status`),
//! which reads the last stored response of another request.
//!
//! Every lookup says where its value came from ([`Source`]), and a name that cannot be
//! resolved is an error, never an empty string.

pub mod path;
pub mod template;

use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;
use paralysis_workspace::{KeyValue, Request, Variable, Workspace};

pub use template::{has_vars, references, Segment};

/// Where a variable's value came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Config,
    Environment(String),
    /// A folder's `_folder.yaml`; the id is empty for `requests/_folder.yaml`.
    Folder(String),
    Request,
    /// `local/secrets.yaml`: `global` (`None`) or one environment's section.
    Secrets(Option<String>),
    Runtime,
    OsEnv,
    Builtin,
    /// The last stored response of the request with this id.
    Response(String),
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Config => write!(f, "config.yaml"),
            Source::Environment(name) => write!(f, "environments/{name}.yaml"),
            Source::Folder(id) if id.is_empty() => write!(f, "requests/_folder.yaml"),
            Source::Folder(id) => write!(f, "requests/{id}/_folder.yaml"),
            Source::Request => write!(f, "this request"),
            Source::Secrets(None) => write!(f, "local/secrets.yaml (global)"),
            Source::Secrets(Some(env)) => write!(f, "local/secrets.yaml ({env})"),
            Source::Runtime => write!(f, "runtime value (extract or script)"),
            Source::OsEnv => write!(f, "OS environment"),
            Source::Builtin => write!(f, "built-in"),
            Source::Response(id) => write!(f, "last response of {id}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VarError {
    Unknown { name: String },
    /// Declared `!secret` but has no value in `local/secrets.yaml`.
    UnsetSecret { name: String, environment: Option<String> },
    Cycle { chain: Vec<String> },
    MissingEnv { name: String },
    UnknownBuiltin { name: String },
    /// `response.<id>...` for a request that has no stored response.
    NeedsResponse { request: String },
    /// `response.<id>...` that does not point at anything in that response.
    Response { request: String, message: String },
    Syntax { expr: String, message: String },
}

impl fmt::Display for VarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VarError::Unknown { name } => write!(f, "Unknown variable {{{{ {name} }}}}"),
            VarError::UnsetSecret { name, environment } => {
                write!(f, "The secret {{{{ {name} }}}} has no value")?;
                if let Some(env) = environment {
                    write!(f, " for {env}")?;
                }
                write!(f, "; set it in .paralysis/local/secrets.yaml")
            }
            VarError::Cycle { chain } => write!(f, "Variables refer to each other: {}", chain.join(" → ")),
            VarError::MissingEnv { name } => write!(f, "The OS environment variable {name} is not set"),
            VarError::UnknownBuiltin { name } => {
                write!(f, "Unknown built-in {{{{ {name} }}}}; use $uuid, $timestamp, $isoTimestamp or $randomInt")
            }
            VarError::NeedsResponse { request } => write!(f, "{request} has no stored response yet; send it first"),
            VarError::Response { request, message } => write!(f, "Response of {request}: {message}"),
            VarError::Syntax { expr, message } => write!(f, "{{{{ {expr} }}}}: {message}"),
        }
    }
}

impl std::error::Error for VarError {}

/// A resolved value and where it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub value: String,
    pub source: Source,
}

/// What `{{ response.<id>... }}` reads.
#[derive(Clone, Debug, Default)]
pub struct StoredResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Looks up the newest stored response of a request, by request id.
pub trait Responses: Send + Sync {
    fn latest(&self, request_id: &str) -> Option<StoredResponse>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Text(String),
    /// Declared `!secret` at this level, with no value.
    Secret,
}

#[derive(Clone, Debug)]
struct Layer {
    source: Source,
    values: IndexMap<String, Value>,
}

type EnvLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// The variables that apply to one request.
pub struct Scope {
    /// Lowest priority first.
    layers: Vec<Layer>,
    environment: Option<String>,
    responses: Option<Arc<dyn Responses>>,
    os_env: EnvLookup,
    /// Names declared `!secret` anywhere: their values are masked in history.
    secret_names: HashSet<String>,
    /// Values of secrets used so far.
    secrets_used: RefCell<Vec<String>>,
}

impl fmt::Debug for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scope").field("layers", &self.layers).field("environment", &self.environment).finish()
    }
}

fn rows(rows: &[KeyValue]) -> IndexMap<String, Value> {
    rows.iter()
        .filter(|row| row.enabled && !row.name.trim().is_empty())
        .map(|row| (row.name.trim().to_string(), Value::Text(row.value.clone())))
        .collect()
}

fn declared(vars: &IndexMap<String, Variable>) -> IndexMap<String, Value> {
    vars.iter()
        .map(|(name, var)| {
            let value = match var {
                Variable::Value(text) => Value::Text(text.clone()),
                Variable::Secret => Value::Secret,
            };
            (name.clone(), value)
        })
        .collect()
}

fn texts(map: &IndexMap<String, String>) -> IndexMap<String, Value> {
    map.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| (k.clone(), Value::Text(v.clone()))).collect()
}

impl Scope {
    /// An empty scope: only built-ins and the OS environment.
    pub fn new() -> Self {
        Self {
            layers: Vec::new(),
            environment: None,
            responses: None,
            os_env: Arc::new(|name| std::env::var(name).ok()),
            secret_names: HashSet::new(),
            secrets_used: RefCell::new(Vec::new()),
        }
    }

    /// The scope of `request` in `workspace` with `environment` selected and the
    /// given runtime values (from `local/state.yaml`).
    pub fn for_request(
        workspace: &Workspace,
        request: &Request,
        environment: Option<&str>,
        runtime: Option<&IndexMap<String, String>>,
    ) -> Self {
        let mut scope = Scope::new();
        scope.environment = environment.map(str::to_string);
        scope.secret_names = workspace.secret_names().into_iter().map(str::to_string).collect();
        scope.push(Source::Config, declared(&workspace.config.variables));
        if let Some(env) = environment.and_then(|name| workspace.environment(name)) {
            scope.push(Source::Environment(env.name.clone()), declared(&env.variables));
        }
        for (id, settings) in workspace.folder_chain(&request.id) {
            scope.push(Source::Folder(id.to_string()), rows(&settings.variables));
        }
        scope.push(Source::Request, rows(&request.variables));
        scope.push(Source::Secrets(None), texts(&workspace.secrets.global));
        if let Some(env) = environment {
            if let Some(values) = workspace.secrets.environments.get(env) {
                scope.push(Source::Secrets(Some(env.to_string())), texts(values));
            }
        }
        if let Some(runtime) = runtime {
            scope.push(Source::Runtime, texts(runtime));
        }
        scope
    }

    fn push(&mut self, source: Source, values: IndexMap<String, Value>) {
        if !values.is_empty() {
            self.layers.push(Layer { source, values });
        }
    }

    /// Add a layer above every other one, e.g. runtime values set during a run.
    pub fn with_layer(mut self, source: Source, values: &IndexMap<String, String>) -> Self {
        self.push(source, texts(values));
        self
    }

    pub fn with_responses(mut self, responses: Arc<dyn Responses>) -> Self {
        self.responses = Some(responses);
        self
    }

    /// Replace the OS environment lookup (for tests).
    pub fn with_os_env(mut self, lookup: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> Self {
        self.os_env = Arc::new(lookup);
        self
    }

    /// Replace every `{{ ... }}` in `text`.
    pub fn render(&self, text: &str) -> Result<String, VarError> {
        self.render_inner(text, &mut Vec::new())
    }

    /// Like [`Scope::render`], but collects every error instead of stopping at the first.
    pub fn check(&self, text: &str) -> Vec<VarError> {
        template::references(text).into_iter().filter_map(|expr| self.eval(expr, &mut Vec::new()).err()).collect()
    }

    /// The value of one expression (the text between the braces) and its source.
    pub fn lookup(&self, expr: &str) -> Result<Resolved, VarError> {
        self.eval(expr.trim(), &mut Vec::new())
    }

    /// Every variable name in the scope with its resolution, sorted by name.
    pub fn all(&self) -> Vec<(String, Result<Resolved, VarError>)> {
        let mut names: Vec<&String> = self.layers.iter().flat_map(|layer| layer.values.keys()).collect();
        names.sort();
        names.dedup();
        names.into_iter().map(|name| (name.clone(), self.lookup(name))).collect()
    }

    /// The values of secrets used by renders so far, longest first, for masking.
    pub fn secret_values(&self) -> Vec<String> {
        let mut values = self.secrets_used.borrow().clone();
        values.sort_by_key(|v| std::cmp::Reverse(v.len()));
        values.dedup();
        values
    }

    fn render_inner(&self, text: &str, stack: &mut Vec<String>) -> Result<String, VarError> {
        let mut out = String::with_capacity(text.len());
        for segment in template::parse(text) {
            match segment {
                Segment::Text(text) => out.push_str(text),
                Segment::Var { expr, .. } => out.push_str(&self.eval(expr, stack)?.value),
            }
        }
        Ok(out)
    }

    fn eval(&self, expr: &str, stack: &mut Vec<String>) -> Result<Resolved, VarError> {
        if let Some(name) = expr.strip_prefix("env.") {
            let value = (self.os_env)(name).ok_or_else(|| VarError::MissingEnv { name: name.to_string() })?;
            return Ok(Resolved { value, source: Source::OsEnv });
        }
        if let Some(name) = expr.strip_prefix('$') {
            return builtin(name).map(|value| Resolved { value, source: Source::Builtin });
        }
        if let Some(rest) = expr.strip_prefix("response.") {
            return self.response(rest);
        }
        self.variable(expr, stack)
    }

    fn variable(&self, name: &str, stack: &mut Vec<String>) -> Result<Resolved, VarError> {
        let Some(layer) = self.layers.iter().rev().find(|layer| layer.values.contains_key(name)) else {
            return Err(VarError::Unknown { name: name.to_string() });
        };
        let raw = match &layer.values[name] {
            Value::Text(text) => text,
            Value::Secret => {
                return Err(VarError::UnsetSecret { name: name.to_string(), environment: self.environment.clone() })
            }
        };
        if stack.iter().any(|seen| seen == name) {
            let mut chain = stack.clone();
            chain.push(name.to_string());
            return Err(VarError::Cycle { chain });
        }
        stack.push(name.to_string());
        let value = self.render_inner(raw, stack);
        stack.pop();
        let value = value?;
        if (matches!(layer.source, Source::Secrets(_)) || self.secret_names.contains(name)) && !value.is_empty() {
            self.secrets_used.borrow_mut().push(value.clone());
        }
        Ok(Resolved { value, source: layer.source.clone() })
    }

    /// `<request-id>.body.<path>`, `<request-id>.headers.<name>` or `<request-id>.status`.
    fn response(&self, rest: &str) -> Result<Resolved, VarError> {
        let syntax = |message: &str| VarError::Syntax { expr: format!("response.{rest}"), message: message.into() };
        let marker = [".body", ".headers.", ".status"]
            .iter()
            .filter_map(|marker| rest.find(marker).map(|at| (at, *marker)))
            .filter(|(at, marker)| {
                let after = &rest[at + marker.len()..];
                *marker == ".headers." || after.is_empty() || after.starts_with('.') || after.starts_with('[')
            })
            .min_by_key(|(at, _)| *at);
        let Some((at, marker)) = marker else {
            return Err(syntax("expected response.<request>.body.<path>, .headers.<name> or .status"));
        };
        let request = &rest[..at];
        let tail = &rest[at + marker.len()..];
        let stored = self
            .responses
            .as_ref()
            .and_then(|responses| responses.latest(request))
            .ok_or_else(|| VarError::NeedsResponse { request: request.to_string() })?;
        let failed = |message: String| VarError::Response { request: request.to_string(), message };
        let value = match marker {
            ".status" => stored.status.to_string(),
            ".headers." => stored
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(tail))
                .map(|(_, value)| value.clone())
                .ok_or_else(|| failed(format!("no `{tail}` header")))?,
            _ => {
                let tail = tail.strip_prefix('.').unwrap_or(tail);
                if tail.is_empty() {
                    String::from_utf8_lossy(&stored.body).into_owned()
                } else {
                    let json: serde_json::Value =
                        serde_json::from_slice(&stored.body).map_err(|_| failed("the body is not JSON".into()))?;
                    let found = path::select(&json, tail).map_err(failed)?;
                    path::to_text(found.ok_or_else(|| failed(format!("nothing at body.{tail}")))?)
                }
            }
        };
        Ok(Resolved { value, source: Source::Response(request.to_string()) })
    }
}

impl Default for Scope {
    fn default() -> Self {
        Scope::new()
    }
}

fn builtin(name: &str) -> Result<String, VarError> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    Ok(match name {
        "uuid" => uuid::Uuid::new_v4().to_string(),
        "timestamp" => now.as_secs().to_string(),
        "isoTimestamp" => iso_timestamp(now.as_millis() as i64),
        "randomInt" => fastrand::u32(0..1000).to_string(),
        _ => return Err(VarError::UnknownBuiltin { name: format!("${name}") }),
    })
}

/// `2026-12-09T14:03:07.123Z` for milliseconds since the Unix epoch.
pub fn iso_timestamp(millis: i64) -> String {
    let secs = millis.div_euclid(1000);
    let ms = millis.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{ms:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use std::fs;

    use paralysis_workspace::{Method, TreeNode, DIR_NAME};

    use super::*;

    fn workspace(files: &[(&str, &str)]) -> (tempfile::TempDir, Workspace) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(DIR_NAME);
        for (path, text) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        fs::create_dir_all(root.join("requests")).unwrap();
        let ws = Workspace::load(&root).unwrap();
        assert!(ws.problems.is_empty(), "{:?}", ws.problems);
        (temp, ws)
    }

    fn request(ws: &Workspace, id: &str) -> Request {
        match TreeNode::find(&ws.tree, id) {
            Some(TreeNode::Request(request)) => request.clone(),
            other => panic!("{id}: {other:?}"),
        }
    }

    #[test]
    fn layers_in_priority_order() {
        let (_t, ws) = workspace(&[
            ("config.yaml", "variables:\n  a: config\n  b: config\n  c: config\n  d: config\n  e: config\n  f: config\n"),
            ("environments/dev.yaml", "variables:\n  b: env\n  c: env\n  d: env\n  e: env\n  f: env\n"),
            ("requests/_folder.yaml", "variables:\n  c: root\n  d: root\n  e: root\n  f: root\n"),
            ("requests/users/_folder.yaml", "variables:\n  d: users\n  e: users\n  f: users\n"),
            ("requests/users/get.yaml", "url: /\nvariables:\n  e: request\n  f: request\n"),
            ("local/secrets.yaml", "environments:\n  dev:\n    f: secret\n"),
        ]);
        let req = request(&ws, "users/get");
        let scope = Scope::for_request(&ws, &req, Some("dev"), None);
        let got = |name: &str| scope.lookup(name).unwrap();
        assert_eq!(got("a"), Resolved { value: "config".into(), source: Source::Config });
        assert_eq!(got("b").source, Source::Environment("dev".into()));
        assert_eq!(got("c").source, Source::Folder("".into()));
        assert_eq!(got("d"), Resolved { value: "users".into(), source: Source::Folder("users".into()) });
        assert_eq!(got("e").source, Source::Request);
        assert_eq!(got("f").source, Source::Secrets(Some("dev".into())));

        let runtime = IndexMap::from([("a".to_string(), "rt".to_string())]);
        let scope = Scope::for_request(&ws, &req, Some("dev"), Some(&runtime));
        assert_eq!(scope.lookup("a").unwrap(), Resolved { value: "rt".into(), source: Source::Runtime });
        assert_eq!(scope.all().len(), 6);
    }

    #[test]
    fn nested_values_secrets_and_errors() {
        let (_t, ws) = workspace(&[
            ("config.yaml", "variables:\n  api_version: v1\n  loop_a: '{{ loop_b }}'\n  loop_b: '{{ loop_a }}'\n"),
            (
                "environments/staging.yaml",
                "variables:\n  base_url: https://s.test/{{ api_version }}\n  token: !secret\n  other: !secret\n",
            ),
            ("local/secrets.yaml", "environments:\n  staging:\n    token: '{{ env.TOKEN }}'\n"),
        ]);
        let req = Request::new("x", "", Method::Get, "");
        let scope = Scope::for_request(&ws, &req, Some("staging"), None)
            .with_os_env(|name| (name == "TOKEN").then(|| "s3cret".to_string()));
        assert_eq!(scope.render("{{base_url}}/users").unwrap(), "https://s.test/v1/users");
        assert_eq!(scope.render("Bearer {{ token }}").unwrap(), "Bearer s3cret");
        assert_eq!(scope.secret_values(), ["s3cret"]);
        assert!(matches!(scope.render("{{ other }}"), Err(VarError::UnsetSecret { .. })));
        assert!(matches!(scope.render("{{ nope }}"), Err(VarError::Unknown { .. })));
        assert!(matches!(scope.render("{{ env.NOPE }}"), Err(VarError::MissingEnv { .. })));
        assert!(matches!(scope.render("{{ $nope }}"), Err(VarError::UnknownBuiltin { .. })));
        let Err(VarError::Cycle { chain }) = scope.render("{{ loop_a }}") else { panic!() };
        assert_eq!(chain, ["loop_a", "loop_b", "loop_a"]);
        assert_eq!(scope.check("{{ nope }} {{ base_url }} {{ other }}").len(), 2);
        assert_eq!(scope.render("no vars {{ }}").unwrap(), "no vars {{ }}");
    }

    #[test]
    fn without_environment_a_secret_in_config_needs_a_global_value() {
        let (_t, ws) = workspace(&[
            ("config.yaml", "variables:\n  key: !secret\n"),
            ("local/secrets.yaml", "global:\n  key: g\n"),
        ]);
        let scope = Scope::for_request(&ws, &Request::new("x", "", Method::Get, ""), None, None);
        assert_eq!(scope.lookup("key").unwrap(), Resolved { value: "g".into(), source: Source::Secrets(None) });
        assert!(ws.unset_secrets(None).is_empty());
    }

    struct Fixed;
    impl Responses for Fixed {
        fn latest(&self, id: &str) -> Option<StoredResponse> {
            (id == "auth/login").then(|| StoredResponse {
                status: 201,
                headers: vec![("Location".into(), "/me".into())],
                body: br#"{"data":{"token":"abc","list":[1,2]}}"#.to_vec(),
            })
        }
    }

    #[test]
    fn reads_other_responses() {
        let scope = Scope::new().with_responses(Arc::new(Fixed));
        let get = |expr: &str| scope.lookup(expr);
        assert_eq!(get("response.auth/login.body.data.token").unwrap().value, "abc");
        assert_eq!(get("response.auth/login.body.data.list[1]").unwrap().value, "2");
        assert_eq!(get("response.auth/login.body.data.list").unwrap().value, "[1,2]");
        assert_eq!(get("response.auth/login.headers.location").unwrap().value, "/me");
        assert_eq!(get("response.auth/login.status").unwrap().value, "201");
        assert_eq!(get("response.auth/login.status").unwrap().source, Source::Response("auth/login".into()));
        assert!(get("response.auth/login.body").unwrap().value.starts_with('{'));
        assert!(matches!(get("response.auth/logout.body.x"), Err(VarError::NeedsResponse { .. })));
        assert!(matches!(get("response.auth/login.body.nope"), Err(VarError::Response { .. })));
        assert!(matches!(get("response.auth/login"), Err(VarError::Syntax { .. })));
        assert!(matches!(Scope::new().lookup("response.a.status"), Err(VarError::NeedsResponse { .. })));
    }

    #[test]
    fn builtins() {
        let scope = Scope::new();
        assert_eq!(scope.render("{{ $uuid }}").unwrap().len(), 36);
        assert!(scope.render("{{ $timestamp }}").unwrap().parse::<u64>().is_ok());
        assert!(scope.render("{{ $randomInt }}").unwrap().parse::<u32>().unwrap() < 1000);
        assert!(scope.render("{{ $isoTimestamp }}").unwrap().ends_with('Z'));
        assert_eq!(iso_timestamp(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_timestamp(1_765_288_987_123), "2025-12-09T14:03:07.123Z");
        assert_eq!(iso_timestamp(951_782_400_000), "2000-02-29T00:00:00.000Z");
    }

    #[test]
    fn sources_read_well() {
        assert_eq!(Source::Folder("users".into()).to_string(), "requests/users/_folder.yaml");
        assert_eq!(Source::Secrets(Some("dev".into())).to_string(), "local/secrets.yaml (dev)");
    }
}
