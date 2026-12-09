//! Pre-request and post-response scripts in [rhai](https://rhai.rs).
//!
//! Scripts come from `_folder.yaml` files (root first) and the request itself, inline
//! or from a `.rhai` file (`!file scripts/sign.rhai`, relative to `.paralysis/`). All
//! scripts of a stage share one scope, so a folder script can prepare something the
//! request's script uses.
//!
//! What a script sees:
//!
//! - `request`: `method`, `url`, `headers` and `query` (maps), `body` (text or `()`);
//!   writable in pre-request scripts
//! - `response` (post only): `status`, `headers` (lower-case names), `body` (text),
//!   `json` (the parsed body, or `()`), `time` (milliseconds), `url`, `size`
//! - `vars`: `vars.get("name")`, `vars["name"]`, `vars.set("name", value)`; values set
//!   become runtime variables
//! - `env`: the selected environment's name, or `()`
//! - `log(value)`, `print(value)`, `test(name, passed)` and `test(name, passed, detail)`
//! - helpers: `uuid()`, `now()` (ms), `timestamp()` (s), `iso_timestamp()`,
//!   `base64_encode`, `base64_decode`, `hex_encode`, `url_encode`, `md5`, `sha256`,
//!   `hmac_sha256`, `hmac_sha256_base64`, `json_parse`, `json_stringify`
//!
//! Scripts run in a sandbox: no modules, no file or network access, and limits on
//! operations, call depth, sizes and running time.

use std::fmt;
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use hmac::{Hmac, KeyInit, Mac};
use indexmap::IndexMap;
use md5::Md5;
use paralysis_http::{Body, HttpRequest, HttpResponse};
use paralysis_workspace::{Request, Script, Workspace};
use rhai::{Dynamic, Engine, EvalAltResult, Map, Position, Scope, AST};
use sha2::{Digest, Sha256};

/// Longest a stage's scripts may run together.
pub const TIME_LIMIT: Duration = Duration::from_secs(5);

/// One script to run, and where it came from for error messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptSource {
    /// `requests/auth/_folder.yaml`, `scripts/sign.rhai`, `this request`, ...
    pub origin: String,
    pub code: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Pre,
    Post,
}

/// The scripts of `stage` for `request`: folders from the root down, then the request.
pub fn collect(workspace: &Workspace, request: &Request, stage: Stage) -> Result<Vec<ScriptSource>, String> {
    let pick = |scripts: &paralysis_workspace::Scripts| match stage {
        Stage::Pre => scripts.pre.clone(),
        Stage::Post => scripts.post.clone(),
    };
    let mut sources = Vec::new();
    let mut add = |script: Option<Script>, origin: String| -> Result<(), String> {
        match script {
            None => {}
            Some(Script::Inline(code)) => sources.push(ScriptSource { origin, code }),
            Some(Script::File(path)) => {
                let code = fs::read_to_string(workspace.dir.join(&path))
                    .map_err(|err| format!("cannot read script {path} (from {origin}): {err}"))?;
                sources.push(ScriptSource { origin: path, code });
            }
        }
        Ok(())
    };
    for (id, settings) in workspace.folder_chain(&request.id) {
        let origin = if id.is_empty() { "requests/_folder.yaml".to_string() } else { format!("requests/{id}/_folder.yaml") };
        add(pick(&settings.scripts), origin)?;
    }
    add(pick(&request.scripts), format!("requests/{}.yaml", request.id))?;
    Ok(sources)
}

/// A failed script, with where it failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptError {
    pub origin: String,
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub message: String,
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.origin)?;
        if let Some(line) = self.line {
            write!(f, ":{line}")?;
            if let Some(column) = self.column {
                write!(f, ":{column}")?;
            }
        }
        write!(f, ": {}", self.message)
    }
}

impl std::error::Error for ScriptError {}

/// One `test(...)` call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestResult {
    pub name: String,
    pub passed: bool,
    pub detail: Option<String>,
}

/// What scripts produced besides changing the request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub logs: Vec<String>,
    pub tests: Vec<TestResult>,
    /// Runtime variables set with `vars.set` or `vars[...] = ...`.
    pub vars: IndexMap<String, String>,
}

/// Variables visible to scripts: a snapshot of the resolved scope, plus what scripts set.
#[derive(Default)]
struct Shared {
    variables: IndexMap<String, String>,
    report: Report,
}

#[derive(Clone)]
struct Vars(Arc<Mutex<Shared>>);

impl Vars {
    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn get(&mut self, name: &str) -> Dynamic {
        self.lock().variables.get(name).map_or(Dynamic::UNIT, |v| v.clone().into())
    }

    fn set(&mut self, name: &str, value: Dynamic) {
        let value = text(value);
        let mut shared = self.lock();
        shared.variables.insert(name.to_string(), value.clone());
        shared.report.vars.insert(name.to_string(), value);
    }
}

/// What the scripts run against.
pub struct Environment<'a> {
    /// The selected environment's name.
    pub name: Option<&'a str>,
    /// Resolved variables of the request, by name.
    pub variables: &'a IndexMap<String, String>,
}

fn text(value: Dynamic) -> String {
    if value.is_string() {
        value.into_string().unwrap_or_default()
    } else if value.is_unit() {
        String::new()
    } else {
        value.to_string()
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hmac_bytes(key: &str, message: &str) -> Vec<u8> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key.as_bytes()).expect("HMAC takes keys of any length");
    mac.update(message.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn now_millis() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64
}

fn json_to_dynamic(value: &serde_json::Value) -> Dynamic {
    rhai::serde::to_dynamic(value).unwrap_or(Dynamic::UNIT)
}

/// A sandboxed engine whose output goes to `shared`.
fn engine(shared: Arc<Mutex<Shared>>) -> Engine {
    let mut engine = Engine::new();
    engine
        .set_max_operations(5_000_000)
        .set_max_call_levels(64)
        .set_max_expr_depths(64, 32)
        .set_max_string_size(16 << 20)
        .set_max_array_size(100_000)
        .set_max_map_size(100_000);
    let started = Instant::now();
    engine.on_progress(move |_| (started.elapsed() > TIME_LIMIT).then(|| "the script ran too long".into()));

    let log = |shared: &Arc<Mutex<Shared>>| {
        let shared = shared.clone();
        move |line: &str| shared.lock().unwrap_or_else(|e| e.into_inner()).report.logs.push(line.to_string())
    };
    let print = log(&shared);
    engine.on_print(move |line| print(line));
    let debug = log(&shared);
    engine.on_debug(move |line, _, _| debug(line));
    let logger = log(&shared);
    engine.register_fn("log", move |value: Dynamic| logger(&text(value)));

    let tests = shared.clone();
    let record = move |name: &str, passed: bool, detail: Option<String>| {
        let mut shared = tests.lock().unwrap_or_else(|e| e.into_inner());
        shared.report.tests.push(TestResult { name: name.to_string(), passed, detail });
    };
    let record2 = record.clone();
    engine.register_fn("test", move |name: &str, passed: bool| record(name, passed, None));
    engine.register_fn("test", move |name: &str, passed: bool, detail: Dynamic| record2(name, passed, Some(text(detail))));

    engine
        .register_type_with_name::<Vars>("Vars")
        .register_fn("get", Vars::get)
        .register_fn("set", Vars::set)
        .register_fn("has", |vars: &mut Vars, name: &str| vars.lock().variables.contains_key(name))
        .register_indexer_get(Vars::get)
        .register_indexer_set(Vars::set);

    engine
        .register_fn("uuid", || uuid::Uuid::new_v4().to_string())
        .register_fn("now", now_millis)
        .register_fn("timestamp", || now_millis() / 1000)
        .register_fn("iso_timestamp", || paralysis_vars::iso_timestamp(now_millis()))
        .register_fn("base64_encode", |s: &str| base64::engine::general_purpose::STANDARD.encode(s))
        .register_fn("base64_decode", |s: &str| -> Result<String, Box<EvalAltResult>> {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(s.trim())
                .map_err(|err| format!("base64_decode: {err}"))?;
            String::from_utf8(bytes).map_err(|_| "base64_decode: the result is not text".into())
        })
        .register_fn("hex_encode", |s: &str| hex(s.as_bytes()))
        .register_fn("url_encode", |s: &str| url_encode(s))
        .register_fn("md5", |s: &str| hex(&Md5::digest(s.as_bytes())))
        .register_fn("sha256", |s: &str| hex(&Sha256::digest(s.as_bytes())))
        .register_fn("hmac_sha256", |key: &str, message: &str| hex(&hmac_bytes(key, message)))
        .register_fn("hmac_sha256_base64", |key: &str, message: &str| {
            base64::engine::general_purpose::STANDARD.encode(hmac_bytes(key, message))
        })
        .register_fn("json_parse", |s: &str| -> Result<Dynamic, Box<EvalAltResult>> {
            let value: serde_json::Value = serde_json::from_str(s).map_err(|err| format!("json_parse: {err}"))?;
            Ok(json_to_dynamic(&value))
        })
        .register_fn("json_stringify", |value: Dynamic| -> Result<String, Box<EvalAltResult>> {
            let value: serde_json::Value =
                rhai::serde::from_dynamic(&value).map_err(|err| format!("json_stringify: {err}"))?;
            Ok(value.to_string())
        });
    engine
}

fn position_error(origin: &str, position: Position, message: String) -> ScriptError {
    ScriptError { origin: origin.to_string(), line: position.line(), column: position.position(), message }
}

fn run_all(engine: &Engine, scope: &mut Scope, scripts: &[ScriptSource]) -> Result<(), ScriptError> {
    for script in scripts {
        let ast: AST = engine
            .compile(&script.code)
            .map_err(|err| position_error(&script.origin, err.1, err.0.to_string()))?;
        engine.run_ast_with_scope(scope, &ast).map_err(|err| {
            let position = err.position();
            let message = match *err {
                EvalAltResult::ErrorTerminated(..) => "the script ran too long".to_string(),
                ref other => other.to_string().split(" (line ").next().unwrap_or_default().to_string(),
            };
            position_error(&script.origin, position, message)
        })?;
    }
    Ok(())
}

fn pairs_map(pairs: &[(String, String)], lowercase: bool) -> Map {
    pairs
        .iter()
        .map(|(name, value)| {
            let name = if lowercase { name.to_ascii_lowercase() } else { name.clone() };
            (name.into(), value.clone().into())
        })
        .collect()
}

fn request_map(request: &HttpRequest) -> Map {
    let mut map = Map::new();
    map.insert("method".into(), request.method.clone().into());
    map.insert("url".into(), request.url.clone().into());
    map.insert("headers".into(), pairs_map(&request.headers, false).into());
    map.insert("query".into(), pairs_map(&request.query, false).into());
    let body = match &request.body {
        Body::Bytes { data, .. } => std::str::from_utf8(data).map_or(Dynamic::UNIT, |text| text.to_string().into()),
        Body::None => Dynamic::UNIT,
    };
    map.insert("body".into(), body);
    map
}

/// Apply the edits a script made to a header or query map: names it removed are
/// dropped, values it changed or added replace every entry with that name. Untouched
/// entries keep their order and duplicates.
fn apply_pairs(pairs: &mut Vec<(String, String)>, before: &Map, after: &Map, case_insensitive: bool) {
    let same = |a: &str, b: &str| if case_insensitive { a.eq_ignore_ascii_case(b) } else { a == b };
    for name in before.keys() {
        if !after.contains_key(name) {
            pairs.retain(|(n, _)| !same(n, name));
        }
    }
    for (name, value) in after {
        let value = text(value.clone());
        if before.get(name).map(|old| text(old.clone())) == Some(value.clone()) {
            continue;
        }
        pairs.retain(|(n, _)| !same(n, name));
        pairs.push((name.to_string(), value));
    }
}

fn shared_state(env: &Environment) -> (Arc<Mutex<Shared>>, Scope<'static>) {
    let shared = Arc::new(Mutex::new(Shared { variables: env.variables.clone(), report: Report::default() }));
    let mut scope = Scope::new();
    scope.push("vars", Vars(shared.clone()));
    scope.push_constant("env", env.name.map_or(Dynamic::UNIT, |name| name.to_string().into()));
    (shared, scope)
}

fn take_report(shared: &Arc<Mutex<Shared>>) -> Report {
    std::mem::take(&mut shared.lock().unwrap_or_else(|e| e.into_inner()).report)
}

/// Run pre-request scripts, which may change `request`. The report holds what they
/// logged and set even when one fails.
pub fn run_pre(scripts: &[ScriptSource], request: &mut HttpRequest, env: &Environment) -> (Report, Result<(), ScriptError>) {
    if scripts.is_empty() {
        return (Report::default(), Ok(()));
    }
    let (shared, mut scope) = shared_state(env);
    let before = request_map(request);
    scope.push("request", before.clone());
    let result = run_all(&engine(shared.clone()), &mut scope, scripts);

    if result.is_ok() {
        if let Some(after) = scope.get_value::<Map>("request") {
            apply_request(request, &before, &after);
        }
    }
    (take_report(&shared), result)
}

fn apply_request(request: &mut HttpRequest, before: &Map, after: &Map) {
    let string = |map: &Map, key: &str| map.get(key).map(|v| text(v.clone()));
    if let Some(method) = string(after, "method").filter(|m| !m.trim().is_empty()) {
        request.method = method.trim().to_ascii_uppercase();
    }
    if let Some(url) = string(after, "url").filter(|u| !u.trim().is_empty()) {
        request.url = url;
    }
    let as_map = |map: &Map, key: &str| map.get(key).and_then(|v| v.clone().try_cast::<Map>()).unwrap_or_default();
    apply_pairs(&mut request.headers, &as_map(before, "headers"), &as_map(after, "headers"), true);
    apply_pairs(&mut request.query, &as_map(before, "query"), &as_map(after, "query"), false);
    let (old_body, new_body) = (before.get("body").map(|b| b.to_string()), after.get("body").map(|b| b.to_string()));
    if old_body != new_body {
        match after.get("body") {
            Some(body) if !body.is_unit() => {
                let data = text(body.clone()).into_bytes();
                request.body = match &request.body {
                    Body::Bytes { content_type, .. } => Body::Bytes { content_type: content_type.clone(), data },
                    Body::None => Body::Bytes { content_type: None, data },
                };
            }
            _ => request.body = Body::None,
        }
    }
}

/// Run post-response scripts against `response`.
pub fn run_post(
    scripts: &[ScriptSource],
    request: &HttpRequest,
    response: &HttpResponse,
    env: &Environment,
) -> (Report, Result<(), ScriptError>) {
    if scripts.is_empty() {
        return (Report::default(), Ok(()));
    }
    let (shared, mut scope) = shared_state(env);
    scope.push_constant("request", request_map(request));
    let mut map = Map::new();
    map.insert("status".into(), (response.status as i64).into());
    map.insert("headers".into(), pairs_map(&response.headers, true).into());
    map.insert("body".into(), response.text().into_owned().into());
    let json = serde_json::from_slice::<serde_json::Value>(&response.body).map_or(Dynamic::UNIT, |v| json_to_dynamic(&v));
    map.insert("json".into(), json);
    map.insert("time".into(), (response.timing.total.as_millis() as i64).into());
    map.insert("url".into(), response.url.clone().into());
    map.insert("size".into(), (response.body.len() as i64).into());
    scope.push_constant("response", map);
    let result = run_all(&engine(shared.clone()), &mut scope, scripts);
    (take_report(&shared), result)
}

#[cfg(test)]
mod tests {
    use paralysis_http::Timing;

    use super::*;

    fn source(code: &str) -> Vec<ScriptSource> {
        vec![ScriptSource { origin: "test.rhai".into(), code: code.into() }]
    }

    fn env(vars: &IndexMap<String, String>) -> Environment<'_> {
        Environment { name: Some("dev"), variables: vars }
    }

    fn response(body: &str) -> HttpResponse {
        HttpResponse {
            status: 201,
            reason: None,
            version: "HTTP/1.1".into(),
            url: "http://h.test/x".into(),
            method: "GET".into(),
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: body.as_bytes().to_vec(),
            remote_addr: None,
            resolved: vec![],
            redirects: vec![],
            timing: Timing { total: Duration::from_millis(42), ..Default::default() },
        }
    }

    #[test]
    fn pre_scripts_change_the_request() {
        let vars = IndexMap::from([("secret".to_string(), "k".to_string())]);
        let mut request = HttpRequest::new("GET", "http://h.test/a")
            .header("Accept", "a")
            .header("X-Dup", "1")
            .header("X-Dup", "2")
            .header("X-Gone", "x")
            .query("q", "1")
            .body(Body::json("{\"a\":1}"));
        let code = r#"
            let sig = hmac_sha256(vars.get("secret"), request.body);
            request.headers["X-Signature"] = sig;
            request.headers.remove("X-Gone");
            request.query["page"] = 2;
            request.method = "post";
            request.body = `{"a":2,"env":"${env}"}`;
            vars.set("signed", true);
            log("signed " + sig.len());
        "#;
        let (report, result) = run_pre(&source(code), &mut request, &env(&vars));
        result.unwrap();
        assert_eq!(request.method, "POST");
        let names: Vec<&str> = request.headers.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["Accept", "X-Dup", "X-Dup", "X-Signature"]);
        assert_eq!(request.headers[3].1, hex(&hmac_bytes("k", "{\"a\":1}")));
        assert_eq!(request.query, [("q".to_string(), "1".to_string()), ("page".to_string(), "2".to_string())]);
        let Body::Bytes { content_type, data } = &request.body else { panic!() };
        assert_eq!(content_type.as_deref(), Some("application/json"));
        assert_eq!(String::from_utf8_lossy(data), r#"{"a":2,"env":"dev"}"#);
        assert_eq!(report.vars["signed"], "true");
        assert_eq!(report.logs, ["signed 64"]);
    }

    #[test]
    fn post_scripts_test_and_extract() {
        let vars = IndexMap::new();
        let code = r#"
            test("created", response.status == 201);
            test("fast", response.time < 10, "took " + response.time + " ms");
            test("json type", response.headers["content-type"] == "application/json");
            vars["user_id"] = response.json.data.id;
            print(json_stringify(response.json.data));
        "#;
        let request = HttpRequest::new("GET", "http://h.test/x");
        let (report, result) = run_post(&source(code), &request, &response(r#"{"data":{"id":7}}"#), &env(&vars));
        result.unwrap();
        let summary: Vec<(&str, bool)> = report.tests.iter().map(|t| (t.name.as_str(), t.passed)).collect();
        assert_eq!(summary, [("created", true), ("fast", false), ("json type", true)]);
        assert_eq!(report.tests[1].detail.as_deref(), Some("took 42 ms"));
        assert_eq!(report.vars["user_id"], "7");
        assert_eq!(report.logs, [r#"{"id":7}"#]);
    }

    #[test]
    fn errors_say_where() {
        let vars = IndexMap::new();
        let mut request = HttpRequest::new("GET", "http://h.test/");
        let (_, result) = run_pre(&source("let a = 1;\nlet b = a +;\n"), &mut request, &env(&vars));
        let err = result.unwrap_err();
        assert_eq!((err.origin.as_str(), err.line), ("test.rhai", Some(2)));

        let (_, result) = run_pre(&source("let x = 1;\nthrow \"nope\";"), &mut request, &env(&vars));
        let err = result.unwrap_err();
        assert_eq!(err.line, Some(2));
        assert!(err.message.contains("nope"), "{err}");
        assert!(err.to_string().starts_with("test.rhai:2:"), "{err}");
    }

    #[test]
    fn the_sandbox_holds() {
        let vars = IndexMap::new();
        let mut request = HttpRequest::new("GET", "http://h.test/");
        let (_, result) = run_pre(&source("loop {}"), &mut request, &env(&vars));
        assert!(result.is_err());
        let (_, result) = run_pre(&source("import \"fs\" as fs;"), &mut request, &env(&vars));
        assert!(result.is_err());
        let (_, result) = run_pre(&source("fn f(n) { f(n + 1) } f(0)"), &mut request, &env(&vars));
        assert!(result.is_err());
    }

    #[test]
    fn helpers() {
        let vars = IndexMap::new();
        let code = r#"
            test("b64", base64_decode(base64_encode("hé")) == "hé");
            test("sha", sha256("abc") == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
            test("md5", md5("abc") == "900150983cd24fb0d6963f7d28e17f72");
            test("hmac", hmac_sha256("key", "The quick brown fox jumps over the lazy dog") == "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8");
            test("url", url_encode("a b&c") == "a%20b%26c");
            test("uuid", uuid().len() == 36);
            test("json", json_parse("{\"a\":[1,2]}").a[1] == 2);
            test("iso", iso_timestamp().ends_with("Z"));
            test("hex", hex_encode("A") == "41");
        "#;
        let mut request = HttpRequest::new("GET", "http://h.test/");
        let (report, result) = run_pre(&source(code), &mut request, &env(&vars));
        result.unwrap();
        let failed: Vec<&str> = report.tests.iter().filter(|t| !t.passed).map(|t| t.name.as_str()).collect();
        assert!(failed.is_empty(), "{failed:?}");
    }

    #[test]
    fn collects_folder_and_file_scripts() {
        use paralysis_workspace::{TreeNode, DIR_NAME};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(DIR_NAME);
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        write("requests/_folder.yaml", "scripts:\n  pre: log(\"root\");\n");
        write("requests/a/_folder.yaml", "scripts:\n  pre: !file scripts/a.rhai\n");
        write("scripts/a.rhai", "log(\"a\");");
        write("requests/a/r.yaml", "url: /\nscripts:\n  pre: log(\"r\");\n  post: log(\"post\");\n");
        let ws = Workspace::load(&root).unwrap();
        let Some(TreeNode::Request(request)) = TreeNode::find(&ws.tree, "a/r") else { panic!() };
        let pre = collect(&ws, request, Stage::Pre).unwrap();
        let origins: Vec<&str> = pre.iter().map(|s| s.origin.as_str()).collect();
        assert_eq!(origins, ["requests/_folder.yaml", "scripts/a.rhai", "requests/a/r.yaml"]);
        assert_eq!(collect(&ws, request, Stage::Post).unwrap().len(), 1);

        let mut http = HttpRequest::new("GET", "http://h.test/");
        let (report, result) = run_pre(&pre, &mut http, &env(&IndexMap::new()));
        result.unwrap();
        assert_eq!(report.logs, ["root", "a", "r"]);

        fs::remove_file(root.join("scripts/a.rhai")).unwrap();
        assert!(collect(&ws, request, Stage::Pre).unwrap_err().contains("scripts/a.rhai"));
    }
}
