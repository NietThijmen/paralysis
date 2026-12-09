//! An Insomnia v4 export (`__export_format: 4`, JSON or YAML) to a [`Plan`].
//!
//! Request groups become folders, requests become request files, and each
//! sub-environment becomes an environment file holding the base environment's
//! values with its own on top. `{{ _.name }}` becomes `{{ name }}`; template tags
//! such as `{% response ... %}` are kept as they are and reported.

use std::collections::HashMap;
use std::path::PathBuf;

use paralysis_workspace::config::Variable;
use paralysis_workspace::request::{ApiKeyIn, Auth, AuthKind, BodyKind, FormPart, KeyValue, Method, RequestBody};
use paralysis_workspace::Request;
use serde_json::Value;

use crate::plan::{slug, Plan, PlannedFolder, PlannedVariables};

/// Read an export from JSON or YAML text.
pub fn parse(text: &str) -> Result<Value, String> {
    let value: Value = if text.trim_start().starts_with('{') {
        serde_json::from_str(text).map_err(|err| format!("not valid JSON: {err}"))?
    } else {
        serde_yaml_ng::from_str(text).map_err(|err| format!("not valid YAML: {err}"))?
    };
    match value.get("__export_format").and_then(Value::as_u64) {
        Some(4) => Ok(value),
        Some(other) => Err(format!("Insomnia export format {other} is not supported; export as v4 (Insomnia v4 JSON)")),
        None => Err("not an Insomnia export: it has no `__export_format`".into()),
    }
}

fn resources(export: &Value) -> impl Iterator<Item = &Value> {
    export.get("resources").and_then(Value::as_array).into_iter().flatten()
}

fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The folder name an import gets by default: the workspace's name.
pub fn default_folder(export: &Value) -> String {
    let name = resources(export).find(|r| str_field(r, "_type") == "workspace").map(|w| str_field(w, "name"));
    let folder = slug(name.unwrap_or("insomnia"), 24);
    if folder.is_empty() { "insomnia".into() } else { folder }
}

/// `{{ _.name }}` / `{{_.name}}` → `{{ name }}`. Returns whether a `{% %}` tag was seen.
fn convert_template(text: &str) -> (String, bool) {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find("}}") else {
            out.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let expr = rest[open + 2..open + close].trim();
        let expr = expr.strip_prefix("_.").unwrap_or(expr);
        out.push_str(&format!("{{{{ {expr} }}}}"));
        rest = &rest[open + close + 2..];
    }
    out.push_str(rest);
    let tag = out.contains("{%");
    (out, tag)
}

struct Cx {
    warnings: Vec<String>,
    tags: Vec<String>,
}

impl Cx {
    fn text(&mut self, text: &str, place: &str) -> String {
        let (out, tag) = convert_template(text);
        if tag && !self.tags.iter().any(|t| t == place) {
            self.tags.push(place.to_string());
        }
        out
    }
}

/// Convert `export`. `source` is recorded in the folder (`insomnia:<source>`).
pub fn plan(export: &Value, source: &str) -> Plan {
    let mut cx = Cx { warnings: Vec::new(), tags: Vec::new() };
    let mut plan = Plan { source: format!("insomnia:{source}"), ..Default::default() };
    let all: Vec<&Value> = resources(export).collect();
    let workspace = all.iter().find(|r| str_field(r, "_type") == "workspace");
    plan.title = workspace.map(|w| str_field(w, "name").to_string()).unwrap_or_else(|| "Insomnia".into());
    let workspace_id = workspace.map(|w| str_field(w, "_id")).unwrap_or_default();

    // Folder ids: each group's path of slugs, unique among its siblings.
    let mut folder_ids: HashMap<&str, String> = HashMap::new();
    let groups: Vec<&Value> = all.iter().copied().filter(|r| str_field(r, "_type") == "request_group").collect();
    let mut pending = groups.clone();
    let mut taken: HashMap<String, usize> = HashMap::new();
    // Parents come before children, but exports are not guaranteed to be ordered.
    for _ in 0..=groups.len() {
        pending.retain(|group| {
            let parent = str_field(group, "parentId");
            let parent_path = if parent == workspace_id {
                Some(String::new())
            } else {
                folder_ids.get(parent).cloned()
            };
            let Some(parent_path) = parent_path else { return true };
            let base = slug(str_field(group, "name"), 40);
            let base = if base.is_empty() { "folder".to_string() } else { base };
            let id = unique(&mut taken, if parent_path.is_empty() { base } else { format!("{parent_path}/{base}") });
            let auth = auth(&mut cx, group.get("authentication"));
            plan.folders.push(PlannedFolder { id: id.clone(), name: str_field(group, "name").to_string(), auth });
            folder_ids.insert(str_field(group, "_id"), id);
            false
        });
    }
    if !pending.is_empty() {
        cx.warnings.push(format!("{} folders have a missing parent; skipped", pending.len()));
    }

    for resource in all.iter().filter(|r| str_field(r, "_type") == "request") {
        let parent = str_field(resource, "parentId");
        let folder = if parent == workspace_id {
            String::new()
        } else {
            match folder_ids.get(parent) {
                Some(folder) => folder.clone(),
                None => continue,
            }
        };
        let name = str_field(resource, "name");
        let base = slug(name, 60);
        let base = if base.is_empty() { "request".to_string() } else { base };
        let id = unique(&mut taken, if folder.is_empty() { base } else { format!("{folder}/{base}") });
        plan.requests.push(request(&mut cx, resource, id));
    }

    for (kind, count) in [("grpc_request", "gRPC requests"), ("websocket_request", "WebSocket requests")] {
        let n = all.iter().filter(|r| str_field(r, "_type") == kind).count();
        if n > 0 {
            cx.warnings.push(format!("{n} {count} skipped"));
        }
    }

    // Environments: the base (parent is the workspace) and its sub-environments.
    let base = all.iter().find(|r| str_field(r, "_type") == "environment" && str_field(r, "parentId") == workspace_id);
    let base_data = base.map(|b| flatten(&mut cx, b.get("data"))).unwrap_or_default();
    let subs: Vec<&&Value> = all
        .iter()
        .filter(|r| str_field(r, "_type") == "environment" && base.is_some_and(|b| str_field(r, "parentId") == str_field(b, "_id")))
        .collect();
    if subs.is_empty() {
        if !base_data.is_empty() {
            plan.variables.push(PlannedVariables { environment: None, variables: base_data });
        }
    } else {
        for sub in subs {
            let name = slug(str_field(sub, "name"), 40);
            let name = if name.is_empty() { "environment".into() } else { name };
            let mut variables = flatten(&mut cx, sub.get("data"));
            for (key, value) in &base_data {
                if !variables.iter().any(|(k, _)| k == key) {
                    variables.push((key.clone(), value.clone()));
                }
            }
            plan.variables.push(PlannedVariables { environment: Some(name), variables });
        }
    }

    if !cx.tags.is_empty() {
        cx.warnings.push(format!("Insomnia template tags ({{% %}}) are kept as text in: {}", cx.tags.join(", ")));
    }
    plan.warnings = cx.warnings;
    plan
}

fn unique(taken: &mut HashMap<String, usize>, id: String) -> String {
    let n = taken.entry(id.clone()).or_insert(0);
    *n += 1;
    if *n == 1 { id } else { format!("{id}-{n}") }
}

/// Environment data as variables; nested objects become `a_b` names.
fn flatten(cx: &mut Cx, data: Option<&Value>) -> Vec<(String, Variable)> {
    fn walk(cx: &mut Cx, prefix: &str, value: &Value, out: &mut Vec<(String, Variable)>) {
        match value {
            Value::Object(map) => {
                for (key, value) in map {
                    let name = if prefix.is_empty() { key.clone() } else { format!("{prefix}_{key}") };
                    walk(cx, &name, value, out);
                }
            }
            Value::String(text) => {
                let text = cx.text(text, &format!("environment variable {prefix}"));
                out.push((prefix.to_string(), Variable::Value(text)));
            }
            Value::Null => out.push((prefix.to_string(), Variable::Value(String::new()))),
            other => out.push((prefix.to_string(), Variable::Value(other.to_string()))),
        }
    }
    let mut out = Vec::new();
    if let Some(data) = data {
        walk(cx, "", data, &mut out);
    }
    out
}

fn rows(cx: &mut Cx, value: Option<&Value>, place: &str) -> Vec<KeyValue> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|row| !str_field(row, "name").is_empty())
        .map(|row| KeyValue {
            name: cx.text(str_field(row, "name"), place),
            value: cx.text(str_field(row, "value"), place),
            enabled: row.get("disabled").and_then(Value::as_bool) != Some(true),
        })
        .collect()
}

fn auth(cx: &mut Cx, value: Option<&Value>) -> Option<Auth> {
    let value = value?;
    if value.get("disabled").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let field = |cx: &mut Cx, key: &str| cx.text(str_field(value, key), "auth");
    match str_field(value, "type") {
        "bearer" => Some(Auth::bearer(field(cx, "token"))),
        "basic" => Some(Auth::basic(field(cx, "username"), field(cx, "password"))),
        "digest" => Some(Auth { kind: AuthKind::Digest, username: field(cx, "username"), password: field(cx, "password"), ..Default::default() }),
        "apikey" => Some(Auth {
            kind: AuthKind::ApiKey,
            key_name: field(cx, "key"),
            key_value: field(cx, "value"),
            key_in: if str_field(value, "addTo") == "queryParams" { ApiKeyIn::Query } else { ApiKeyIn::Header },
            ..Default::default()
        }),
        "none" => Some(Auth { kind: AuthKind::None, ..Default::default() }),
        "" => None,
        other => {
            cx.warnings.push(format!("{other} auth is not supported; left out"));
            None
        }
    }
}

fn request(cx: &mut Cx, resource: &Value, id: String) -> Request {
    let place = id.clone();
    let mut request = Request::new(
        id,
        PathBuf::new(),
        Method::parse(&str_field(resource, "method").to_ascii_uppercase()),
        cx.text(str_field(resource, "url"), &place),
    );
    request.name = str_field(resource, "name").to_string();
    request.description = str_field(resource, "description").to_string();
    request.query = rows(cx, resource.get("parameters"), &place);
    request.headers = rows(cx, resource.get("headers"), &place);
    if let Some(auth) = auth(cx, resource.get("authentication")) {
        request.auth = auth;
    }

    let body = resource.get("body");
    let mime = body.map(|b| str_field(b, "mimeType")).unwrap_or_default().to_ascii_lowercase();
    let text = body.map(|b| str_field(b, "text").to_string()).unwrap_or_default();
    let mut kind_header = |kind: BodyKind| {
        // The body kind sets Content-Type; a header with the same value is redundant.
        if let Some(content_type) = kind.content_type() {
            request.headers.retain(|h| !(h.name.eq_ignore_ascii_case("content-type") && h.value.starts_with(content_type)));
        }
        kind
    };
    request.body = match mime.as_str() {
        "" if text.is_empty() => RequestBody::default(),
        "application/json" => RequestBody::text(kind_header(BodyKind::Json), cx.text(&text, &place)),
        "application/xml" | "text/xml" => RequestBody::text(kind_header(BodyKind::Xml), cx.text(&text, &place)),
        "application/graphql" => {
            let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let query = parsed.get("query").and_then(Value::as_str).unwrap_or_default();
            let variables = match parsed.get("variables") {
                Some(Value::Null) | None => String::new(),
                Some(vars) => serde_json::to_string_pretty(vars).unwrap_or_default(),
            };
            request.headers.retain(|h| !h.name.eq_ignore_ascii_case("content-type"));
            RequestBody { kind: BodyKind::GraphQl, content: cx.text(query, &place), variables: cx.text(&variables, &place), ..Default::default() }
        }
        "application/x-www-form-urlencoded" => {
            let params = body.and_then(|b| b.get("params"));
            let lines = rows(cx, params, &place)
                .into_iter()
                .filter(|row| row.enabled)
                .map(|row| format!("{}={}", row.name, row.value))
                .collect::<Vec<_>>()
                .join("\n");
            RequestBody::text(kind_header(BodyKind::Form), lines)
        }
        "multipart/form-data" => {
            let parts = body
                .and_then(|b| b.get("params"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|param| {
                    let name = cx.text(str_field(param, "name"), &place);
                    let mut part = if str_field(param, "type") == "file" {
                        FormPart::file(name, str_field(param, "fileName"))
                    } else {
                        FormPart::text(name, cx.text(str_field(param, "value"), &place))
                    };
                    part.enabled = param.get("disabled").and_then(Value::as_bool) != Some(true);
                    part
                })
                .collect();
            request.headers.retain(|h| !h.name.eq_ignore_ascii_case("content-type"));
            RequestBody { kind: BodyKind::Multipart, parts, ..Default::default() }
        }
        _ if body.is_some_and(|b| b.get("fileName").is_some()) => RequestBody {
            kind: BodyKind::File,
            file: body.map(|b| str_field(b, "fileName").to_string()).unwrap_or_default(),
            content_type: mime.clone(),
            ..Default::default()
        },
        _ => RequestBody::text(BodyKind::Text, cx.text(&text, &place)),
    };
    request
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXPORT: &str = r#"{
      "_type": "export", "__export_format": 4,
      "resources": [
        {"_id": "req_2", "_type": "request", "parentId": "fld_1", "name": "Create user", "method": "POST",
         "url": "{{ _.base_url }}/users", "description": "Makes one",
         "body": {"mimeType": "application/json", "text": "{\"name\": \"{{_.name}}\"}"},
         "headers": [{"name": "Content-Type", "value": "application/json"}, {"name": "X-Off", "value": "1", "disabled": true}],
         "parameters": [], "authentication": {"type": "bearer", "token": "{{ _.token }}"}},
        {"_id": "fld_1", "_type": "request_group", "parentId": "wrk_1", "name": "Users"},
        {"_id": "wrk_1", "_type": "workspace", "name": "My API"},
        {"_id": "req_1", "_type": "request", "parentId": "wrk_1", "name": "Health", "method": "GET",
         "url": "{{ _.base_url }}/health?x={% response 'body', 'req_2', '$.id' %}", "body": {}, "headers": [], "parameters": [{"name": "v", "value": "2"}]},
        {"_id": "env_base", "_type": "environment", "parentId": "wrk_1", "name": "Base", "data": {"base_url": "http://localhost", "token": "", "nested": {"a": 1}}},
        {"_id": "env_prod", "_type": "environment", "parentId": "env_base", "name": "Production", "data": {"base_url": "https://api.example.com"}}
      ]
    }"#;

    #[test]
    fn converts_an_export() {
        let export = parse(EXPORT).unwrap();
        assert_eq!(default_folder(&export), "my-api");
        let plan = plan(&export, "insomnia.json");
        assert_eq!(plan.title, "My API");
        assert_eq!(plan.folders[0].id, "users");
        let create = plan.requests.iter().find(|r| r.id == "users/create-user").unwrap();
        assert_eq!(create.url, "{{ base_url }}/users");
        assert_eq!(create.body.kind, BodyKind::Json);
        assert_eq!(create.body.content, "{\"name\": \"{{ name }}\"}");
        assert_eq!(create.headers, vec![KeyValue { name: "X-Off".into(), value: "1".into(), enabled: false }]);
        assert_eq!(create.auth.token, "{{ token }}");
        let health = plan.requests.iter().find(|r| r.id == "health").unwrap();
        assert_eq!(health.query, vec![KeyValue::new("v", "2")]);

        assert_eq!(plan.variables.len(), 1);
        let prod = &plan.variables[0];
        assert_eq!(prod.environment.as_deref(), Some("production"));
        assert_eq!(prod.variables[0], ("base_url".to_string(), Variable::Value("https://api.example.com".into())));
        assert!(prod.variables.contains(&("nested_a".to_string(), Variable::Value("1".into()))));
        assert!(plan.warnings.iter().any(|w| w.contains("health")));
    }

    #[test]
    fn rejects_other_formats() {
        assert!(parse("{\"__export_format\": 3}").unwrap_err().contains("format 3"));
        assert!(parse("{}").is_err());
    }
}
