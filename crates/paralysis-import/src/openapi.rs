//! OpenAPI 3.0 and 3.1 (JSON or YAML) to a [`Plan`].
//!
//! The document is read as plain JSON, which covers both versions: 3.1's type
//! arrays and `examples` lists are handled where they matter (examples for
//! bodies and parameters). Only local `$ref`s (`#/...`) are followed.
//!
//! - One folder per operation's first tag; untagged operations sit in the import
//!   folder. One request per operation, named from `operationId` or method and path.
//! - Path parameters become `{{ name }}` with a request variable holding the example.
//!   Query and header parameters become rows, enabled when required.
//! - The body comes from the media type's example, or one built from the schema.
//! - The first server becomes `<prefix>_url` in the environments, and the security
//!   scheme becomes the folder's auth with `!secret` variables for its credentials.

use std::path::PathBuf;

use paralysis_workspace::config::Variable;
use paralysis_workspace::request::{
    ApiKeyIn, Auth, AuthKind, BodyKind, FormPart, KeyValue, Method, OAuth2, OAuthGrant, RequestBody,
};
use paralysis_workspace::Request;
use serde_json::{json, Map, Value};

use crate::plan::{slug, var_name, Plan, PlannedFolder, PlannedVariables};

const METHODS: [&str; 8] = ["get", "put", "post", "delete", "options", "head", "patch", "trace"];
const MAX_DEPTH: usize = 8;

/// Read an OpenAPI document from JSON or YAML text.
pub fn parse(text: &str) -> Result<Value, String> {
    let value: Value = if text.trim_start().starts_with('{') {
        serde_json::from_str(text).map_err(|err| format!("not valid JSON: {err}"))?
    } else {
        serde_yaml_ng::from_str(text).map_err(|err| format!("not valid YAML: {err}"))?
    };
    match value.get("openapi").and_then(Value::as_str) {
        Some(version) if version.starts_with("3.") => Ok(value),
        Some(version) => Err(format!("OpenAPI {version} is not supported; 3.0 and 3.1 are")),
        None if value.get("swagger").is_some() => {
            Err("this is a Swagger 2.0 document; convert it to OpenAPI 3 first".into())
        }
        None => Err("not an OpenAPI document: it has no `openapi` version".into()),
    }
}

/// The folder name an import of `spec` gets by default.
pub fn default_folder(spec: &Value) -> String {
    const GENERIC: [&str; 7] = ["swagger", "openapi", "api", "spec", "specification", "the", "rest"];
    let title = spec.pointer("/info/title").and_then(Value::as_str).unwrap_or("api");
    let words: Vec<&str> = title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty() && !GENERIC.contains(&w.to_ascii_lowercase().as_str()) && !w.chars().all(|c| c.is_ascii_digit()))
        .collect();
    let folder = slug(&words.join(" "), 24);
    let folder = if folder.is_empty() { slug(title, 24) } else { folder };
    if folder.is_empty() { "api".into() } else { folder }
}

/// Convert `spec`. `source` is recorded in the folder (`openapi:<source>`) and, when
/// it is a URL, resolves relative server URLs. `folder` is the import folder's id;
/// its last part prefixes the variables (`petstore` → `{{ petstore_url }}`).
pub fn plan(spec: &Value, source: &str, folder: &str) -> Plan {
    let mut cx = Cx { spec, warnings: Vec::new() };
    let last = folder.trim_matches('/').rsplit('/').next().unwrap_or_default();
    let prefix = var_name(if last.is_empty() { "api" } else { last });
    let url_var = format!("{prefix}_url");
    let mut plan = Plan {
        source: format!("openapi:{source}"),
        title: spec.pointer("/info/title").and_then(Value::as_str).unwrap_or("API").to_string(),
        ..Default::default()
    };

    // Server
    let server = server_url(spec, source);
    let mut variables = vec![(url_var.clone(), Variable::Value(server))];

    // Security
    let schemes = spec.pointer("/components/securitySchemes").and_then(Value::as_object);
    let global = first_scheme(spec.get("security"));
    // Without global security, the scheme most operations use becomes the folder's
    // auth; operations without `security` then say so with auth `none`.
    let hoisted = global.is_none();
    let global = global.or_else(|| most_used_scheme(spec).map(Some));
    let mut auths: Vec<(String, Auth)> = Vec::new();
    let mut auth_for = |cx: &mut Cx, name: &str, variables: &mut Vec<(String, Variable)>| -> Option<Auth> {
        if let Some((_, auth)) = auths.iter().find(|(n, _)| n == name) {
            return Some(auth.clone());
        }
        let scheme = schemes.and_then(|s| s.get(name)).map(|s| cx.resolve(s).clone());
        let Some(scheme) = scheme else {
            cx.warnings.push(format!("security scheme `{name}` is not defined"));
            return None;
        };
        let auth = scheme_auth(cx, name, &scheme, &prefix, variables)?;
        auths.push((name.to_string(), auth.clone()));
        Some(auth)
    };
    if let Some(Some(name)) = &global {
        plan.auth = auth_for(&mut cx, name, &mut variables);
    }

    // Tags in the order the document lists them, for folder names.
    let tag_names: Vec<String> = spec
        .get("tags")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|tag| tag.get("name").and_then(Value::as_str).map(str::to_string))
        .collect();
    let mut folders: Vec<PlannedFolder> = Vec::new();

    let paths = spec.get("paths").and_then(Value::as_object).cloned().unwrap_or_default();
    for (path, item) in &paths {
        let item = cx.resolve(item).clone();
        let shared = item.get("parameters").and_then(Value::as_array).cloned().unwrap_or_default();
        for method in METHODS {
            let Some(operation) = item.get(method) else { continue };
            let mut request = operation_request(&mut cx, path, method, operation, &shared, &url_var);

            // Auth: an operation's own `security` overrides the global one.
            let own = first_scheme(operation.get("security")).or_else(|| (hoisted && global.is_some()).then_some(None));
            if let Some(own) = own {
                request.auth = match own {
                    None => Auth { kind: AuthKind::None, ..Default::default() },
                    Some(name) if global.as_ref().and_then(|g| g.as_deref()) == Some(name.as_str()) => Auth::default(),
                    Some(name) => auth_for(&mut cx, &name, &mut variables).unwrap_or_default(),
                };
            }

            let tag = operation.get("tags").and_then(Value::as_array).and_then(|t| t.first()).and_then(Value::as_str);
            if let Some(tag) = tag {
                let folder_id = slug(tag, 40);
                let folder_id = if folder_id.is_empty() { "untagged".to_string() } else { folder_id };
                if !folders.iter().any(|f| f.id == folder_id) {
                    folders.push(PlannedFolder { id: folder_id.clone(), name: tag.to_string(), auth: None });
                }
                request.id = format!("{folder_id}/{}", request.id);
            }
            plan.requests.push(request);
        }
    }
    folders.sort_by_key(|f| tag_names.iter().position(|t| *t == f.name).unwrap_or(usize::MAX));
    plan.folders = folders;
    plan.variables.push(PlannedVariables { environment: None, variables });
    plan.warnings = cx.warnings;
    plan
}

fn most_used_scheme(spec: &Value) -> Option<String> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    let paths = spec.get("paths").and_then(Value::as_object)?;
    for item in paths.values() {
        for method in METHODS {
            if let Some(Some(name)) = item.get(method).and_then(|op| first_scheme(op.get("security"))) {
                match counts.iter_mut().find(|(n, _)| *n == name) {
                    Some((_, count)) => *count += 1,
                    None => counts.push((name, 1)),
                }
            }
        }
    }
    // The first listed wins a tie.
    counts.into_iter().rev().max_by_key(|(_, count)| *count).map(|(name, _)| name)
}

struct Cx<'a> {
    spec: &'a Value,
    warnings: Vec<String>,
}

impl<'a> Cx<'a> {
    /// Follow `$ref`s to the value they point at.
    fn resolve<'v>(&mut self, mut value: &'v Value) -> &'v Value
    where
        'a: 'v,
    {
        for _ in 0..MAX_DEPTH {
            let Some(reference) = value.get("$ref").and_then(Value::as_str) else { return value };
            match reference.strip_prefix('#').and_then(|pointer| self.spec.pointer(pointer)) {
                Some(target) => value = target,
                None => {
                    let warning = format!("cannot follow $ref {reference}");
                    if !self.warnings.contains(&warning) {
                        self.warnings.push(warning);
                    }
                    return &Value::Null;
                }
            }
        }
        value
    }
}

fn server_url(spec: &Value, source: &str) -> String {
    let origin = source
        .split_once("://")
        .map(|(scheme, rest)| format!("{scheme}://{}", rest.split('/').next().unwrap_or_default()));
    let Some(server) = spec.get("servers").and_then(Value::as_array).and_then(|s| s.first()) else {
        return origin.unwrap_or_else(|| "http://localhost".into());
    };
    let mut url = server.get("url").and_then(Value::as_str).unwrap_or("/").to_string();
    if let Some(vars) = server.get("variables").and_then(Value::as_object) {
        for (name, var) in vars {
            let default = var.get("default").map(scalar_text).unwrap_or_default();
            url = url.replace(&format!("{{{name}}}"), &default);
        }
    }
    if url.starts_with('/') {
        url = format!("{}{url}", origin.unwrap_or_else(|| "http://localhost".into()));
    }
    url.trim_end_matches('/').to_string()
}

/// The first scheme of a `security` list: `None` when absent, `Some(None)` when the
/// list is empty (no auth), `Some(Some(name))` otherwise.
fn first_scheme(security: Option<&Value>) -> Option<Option<String>> {
    let list = security?.as_array()?;
    Some(list.iter().find_map(|req| req.as_object()?.keys().next().cloned()))
}

fn scheme_auth(cx: &mut Cx, name: &str, scheme: &Value, prefix: &str, variables: &mut Vec<(String, Variable)>) -> Option<Auth> {
    let kind = scheme.get("type").and_then(Value::as_str).unwrap_or_default();
    let mut secret = |suffix: &str| {
        let var = format!("{prefix}_{suffix}");
        if !variables.iter().any(|(n, _)| *n == var) {
            variables.push((var.clone(), Variable::Secret));
        }
        format!("{{{{ {var} }}}}")
    };
    match kind {
        "http" => match scheme.get("scheme").and_then(Value::as_str).map(str::to_ascii_lowercase).as_deref() {
            Some("basic") => {
                let username = secret("username");
                Some(Auth::basic(username, secret("password")))
            }
            Some("bearer") => Some(Auth::bearer(secret("token"))),
            Some("digest") => Some(Auth {
                kind: AuthKind::Digest,
                username: secret("username"),
                password: secret("password"),
                ..Default::default()
            }),
            other => {
                cx.warnings.push(format!("security scheme `{name}`: HTTP {} auth is not supported", other.unwrap_or("?")));
                None
            }
        },
        "apiKey" => {
            let key_in = match scheme.get("in").and_then(Value::as_str) {
                Some("query") => ApiKeyIn::Query,
                Some("header") => ApiKeyIn::Header,
                _ => {
                    cx.warnings.push(format!("security scheme `{name}`: cookie API keys are not supported; set the cookie as a header"));
                    return None;
                }
            };
            Some(Auth {
                kind: AuthKind::ApiKey,
                key_name: scheme.get("name").and_then(Value::as_str).unwrap_or("X-API-Key").to_string(),
                key_value: secret("api_key"),
                key_in,
                ..Default::default()
            })
        }
        "oauth2" => {
            let flows = scheme.get("flows");
            let (grant, flow) = match (flows.and_then(|f| f.get("clientCredentials")), flows.and_then(|f| f.get("password"))) {
                (Some(flow), _) => (OAuthGrant::ClientCredentials, flow),
                (None, Some(flow)) => (OAuthGrant::Password, flow),
                _ => {
                    cx.warnings.push(format!(
                        "security scheme `{name}`: only the client credentials and password flows are supported; using a bearer token"
                    ));
                    return Some(Auth::bearer(secret("token")));
                }
            };
            let scope = flow
                .get("scopes")
                .and_then(Value::as_object)
                .map(|scopes| scopes.keys().cloned().collect::<Vec<_>>().join(" "))
                .unwrap_or_default();
            let mut auth = Auth {
                kind: AuthKind::OAuth2,
                oauth: OAuth2 {
                    grant,
                    token_url: flow.get("tokenUrl").and_then(Value::as_str).unwrap_or_default().to_string(),
                    client_id: secret("client_id"),
                    client_secret: secret("client_secret"),
                    scope,
                },
                ..Default::default()
            };
            if grant == OAuthGrant::Password {
                auth.username = secret("username");
                auth.password = secret("password");
            }
            Some(auth)
        }
        "openIdConnect" => {
            cx.warnings.push(format!("security scheme `{name}`: OpenID Connect becomes a bearer token"));
            Some(Auth::bearer(secret("token")))
        }
        other => {
            cx.warnings.push(format!("security scheme `{name}`: type `{other}` is not supported"));
            None
        }
    }
}

fn operation_request(cx: &mut Cx, path: &str, method: &str, operation: &Value, shared: &[Value], url_var: &str) -> Request {
    let text = |key: &str| operation.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let stem = match text("operationId").map(|id| slug(&split_camel(id), 60)).filter(|s| !s.is_empty()) {
        Some(stem) => stem,
        None => slug(&format!("{method} {path}"), 60),
    };
    let mut request = Request::new(stem, PathBuf::new(), Method::parse(&method.to_ascii_uppercase()), "");
    request.name = text("summary")
        .or(text("operationId"))
        .map(str::to_string)
        .unwrap_or_else(|| format!("{} {path}", method.to_ascii_uppercase()));
    request.description = text("description").unwrap_or_default().to_string();
    if operation.get("deprecated").and_then(Value::as_bool) == Some(true) {
        request.description = format!("Deprecated.\n{}", request.description).trim_end().to_string();
    }

    // Parameters: the operation's override the path item's of the same name and place.
    let mut params: Vec<Value> = Vec::new();
    for param in shared.iter().chain(operation.get("parameters").and_then(Value::as_array).into_iter().flatten()) {
        let param = cx.resolve(param).clone();
        let key = |p: &Value| (p.get("name").cloned(), p.get("in").cloned());
        params.retain(|p| key(p) != key(&param));
        params.push(param);
    }
    let mut url_path = path.to_string();
    for param in &params {
        let name = param.get("name").and_then(Value::as_str).unwrap_or_default();
        let required = param.get("required").and_then(Value::as_bool).unwrap_or(false);
        let mut value = param_example(cx, param);
        // A path parameter, or a required one, needs something to send.
        if value.is_empty() && (required || param.get("in").and_then(Value::as_str) == Some("path")) {
            if let Some(schema) = param.get("schema") {
                value = scalar_text(&schema_example(cx, schema, 0));
            }
        }
        match param.get("in").and_then(Value::as_str) {
            Some("path") => {
                let var = var_name(name);
                url_path = url_path.replace(&format!("{{{name}}}"), &format!("{{{{ {var} }}}}"));
                request.variables.push(KeyValue::new(var, value));
            }
            Some("query") => request.query.push(KeyValue { name: name.into(), value, enabled: required }),
            Some("header") if !["accept", "content-type", "authorization"].contains(&name.to_ascii_lowercase().as_str()) => {
                request.headers.push(KeyValue { name: name.into(), value, enabled: required })
            }
            _ => {}
        }
    }
    request.url = format!("{{{{ {url_var} }}}}{url_path}");

    if let Some(body) = operation.get("requestBody") {
        let body = cx.resolve(body).clone();
        if let Some(content) = body.get("content").and_then(Value::as_object) {
            request.body = request_body(cx, content, &mut request.headers);
        }
    }
    request
}

/// `listPets` → `list Pets`, so the slug becomes `list-pets`.
fn split_camel(text: &str) -> String {
    let mut out = String::new();
    let mut prev_lower = false;
    for c in text.chars() {
        if c.is_ascii_uppercase() && prev_lower {
            out.push(' ');
        }
        prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        out.push(c);
    }
    out
}

fn scalar_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn param_example(cx: &mut Cx, param: &Value) -> String {
    if let Some(example) = param.get("example") {
        return scalar_text(example);
    }
    if let Some(first) = param.get("examples").and_then(Value::as_object).and_then(|e| e.values().next()) {
        let first = cx.resolve(first).clone();
        if let Some(value) = first.get("value") {
            return scalar_text(value);
        }
    }
    match param.get("schema") {
        Some(schema) => {
            let schema = cx.resolve(schema).clone();
            ["example", "default"]
                .iter()
                .find_map(|key| schema.get(*key))
                .or_else(|| schema.get("examples").and_then(Value::as_array).and_then(|e| e.first()))
                .or_else(|| schema.get("enum").and_then(Value::as_array).and_then(|e| e.first()))
                .map(scalar_text)
                .unwrap_or_default()
        }
        None => String::new(),
    }
}

fn request_body(cx: &mut Cx, content: &Map<String, Value>, headers: &mut Vec<KeyValue>) -> RequestBody {
    let pick = |pred: &dyn Fn(&str) -> bool| content.iter().find(|(ty, _)| pred(&ty.to_ascii_lowercase()));
    let chosen = pick(&|t| t == "application/json")
        .or_else(|| pick(&|t| t.ends_with("+json") || t.contains("json")))
        .or_else(|| pick(&|t| t == "application/x-www-form-urlencoded"))
        .or_else(|| pick(&|t| t == "multipart/form-data"))
        .or_else(|| pick(&|t| t.contains("xml")))
        .or_else(|| pick(&|t| t.starts_with("text/")))
        .or_else(|| content.iter().next());
    let Some((content_type, media)) = chosen else { return RequestBody::default() };
    let media = cx.resolve(media).clone();
    let lower = content_type.to_ascii_lowercase();
    let example = media_example(cx, &media);

    if lower.contains("json") {
        let text = serde_json::to_string_pretty(&example).unwrap_or_default();
        if lower != "application/json" {
            headers.push(KeyValue::new("Content-Type", content_type.clone()));
        }
        return RequestBody::text(BodyKind::Json, text);
    }
    if lower == "application/x-www-form-urlencoded" {
        let lines = object_fields(&example).map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("\n");
        return RequestBody::text(BodyKind::Form, lines);
    }
    if lower == "multipart/form-data" {
        let schema = media.get("schema").map(|s| cx.resolve(s).clone()).unwrap_or(Value::Null);
        let props = schema.get("properties").and_then(Value::as_object).cloned().unwrap_or_default();
        let parts = props
            .iter()
            .map(|(name, prop)| {
                let prop = cx.resolve(prop).clone();
                if prop.get("format").and_then(Value::as_str) == Some("binary") {
                    FormPart::file(name.clone(), "")
                } else {
                    FormPart::text(name.clone(), example.get(name).map(scalar_text).unwrap_or_default())
                }
            })
            .collect();
        return RequestBody { kind: BodyKind::Multipart, parts, ..Default::default() };
    }
    let text = match &example {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        _ if lower.contains("xml") => String::new(),
        other => other.to_string(),
    };
    if lower.contains("xml") {
        if lower != "application/xml" {
            headers.push(KeyValue::new("Content-Type", content_type.clone()));
        }
        return RequestBody::text(BodyKind::Xml, text);
    }
    if lower.starts_with("text/") {
        if lower != "text/plain" {
            headers.push(KeyValue::new("Content-Type", content_type.clone()));
        }
        return RequestBody::text(BodyKind::Text, text);
    }
    RequestBody { kind: BodyKind::File, content_type: content_type.clone(), ..Default::default() }
}

fn object_fields(value: &Value) -> impl Iterator<Item = (String, String)> + '_ {
    value.as_object().into_iter().flatten().map(|(k, v)| (k.clone(), scalar_text(v)))
}

fn media_example(cx: &mut Cx, media: &Value) -> Value {
    if let Some(example) = media.get("example") {
        return example.clone();
    }
    if let Some(first) = media.get("examples").and_then(Value::as_object).and_then(|e| e.values().next()) {
        let first = cx.resolve(first).clone();
        if let Some(value) = first.get("value") {
            return value.clone();
        }
    }
    match media.get("schema") {
        Some(schema) => schema_example(cx, schema, 0),
        None => Value::Null,
    }
}

/// An example value for `schema`: its own example, or one built from its type.
fn schema_example(cx: &mut Cx, schema: &Value, depth: usize) -> Value {
    if depth > MAX_DEPTH {
        return Value::Null;
    }
    let schema = cx.resolve(schema).clone();
    for key in ["example", "default", "const"] {
        if let Some(value) = schema.get(key) {
            return value.clone();
        }
    }
    if let Some(first) = schema.get("examples").and_then(Value::as_array).and_then(|e| e.first()) {
        return first.clone();
    }
    if let Some(first) = schema.get("enum").and_then(Value::as_array).and_then(|e| e.first()) {
        return first.clone();
    }
    if let Some(all) = schema.get("allOf").and_then(Value::as_array) {
        let mut merged = Map::new();
        for part in all {
            match schema_example(cx, part, depth + 1) {
                Value::Object(map) => merged.extend(map),
                other if merged.is_empty() && all.len() == 1 => return other,
                _ => {}
            }
        }
        return Value::Object(merged);
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(first) = schema.get(key).and_then(Value::as_array).and_then(|e| e.first()) {
            return schema_example(cx, first, depth + 1);
        }
    }
    // 3.1 allows a list of types; the first that is not null decides.
    let ty = match schema.get("type") {
        Some(Value::String(ty)) => Some(ty.clone()),
        Some(Value::Array(types)) => types.iter().filter_map(Value::as_str).find(|t| *t != "null").map(str::to_string),
        _ => None,
    };
    let ty = ty.or_else(|| {
        if schema.get("properties").is_some() {
            Some("object".into())
        } else if schema.get("items").is_some() {
            Some("array".into())
        } else {
            None
        }
    });
    match ty.as_deref() {
        Some("object") => {
            let mut map = Map::new();
            if let Some(props) = schema.get("properties").and_then(Value::as_object) {
                for (name, prop) in props {
                    let prop_resolved = cx.resolve(prop).clone();
                    if prop_resolved.get("readOnly").and_then(Value::as_bool) == Some(true) {
                        continue;
                    }
                    map.insert(name.clone(), schema_example(cx, prop, depth + 1));
                }
            }
            Value::Object(map)
        }
        Some("array") => match schema.get("items") {
            Some(items) => json!([schema_example(cx, items, depth + 1)]),
            None => json!([]),
        },
        Some("string") => Value::String(
            match schema.get("format").and_then(Value::as_str) {
                Some("date-time") => "2026-01-01T00:00:00Z",
                Some("date") => "2026-01-01",
                Some("time") => "12:00:00",
                Some("email") => "user@example.com",
                Some("uuid") => "00000000-0000-0000-0000-000000000000",
                Some("uri" | "url") => "https://example.com",
                Some("hostname") => "example.com",
                Some("ipv4") => "192.0.2.1",
                Some("binary" | "byte") => "",
                _ => "string",
            }
            .into(),
        ),
        Some("integer") => json!(0),
        Some("number") => json!(0.0),
        Some("boolean") => json!(true),
        _ => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PETSTORE: &str = r##"
openapi: 3.0.3
info: { title: Petstore, version: "1" }
servers:
  - url: https://{region}.pets.test/v1
    variables: { region: { default: eu } }
security: [ { bearer: [] } ]
tags: [ { name: store }, { name: pets } ]
paths:
  /pets:
    get:
      operationId: listPets
      tags: [pets]
      summary: List pets
      parameters:
        - { name: limit, in: query, schema: { type: integer, default: 20 } }
        - { name: X-Trace, in: header, required: true, schema: { type: string } }
    post:
      operationId: createPet
      tags: [pets]
      requestBody:
        content:
          application/json:
            schema: { $ref: "#/components/schemas/NewPet" }
  /pets/{petId}:
    parameters:
      - { name: petId, in: path, required: true, example: 7, schema: { type: integer } }
    get:
      tags: [pets]
      security: [ { key: [] } ]
  /health:
    get:
      security: []
      operationId: health
  /orders:
    post:
      tags: [store]
      operationId: placeOrder
      requestBody:
        content:
          application/x-www-form-urlencoded:
            schema:
              type: object
              properties: { item: { type: string, example: bone }, qty: { type: integer } }
components:
  securitySchemes:
    bearer: { type: http, scheme: bearer }
    key: { type: apiKey, in: header, name: X-Key }
  schemas:
    NewPet:
      type: object
      required: [name]
      properties:
        id: { type: integer, readOnly: true }
        name: { type: string, example: Rex }
        tags: { type: array, items: { type: string } }
        owner: { $ref: "#/components/schemas/Owner" }
    Owner:
      allOf:
        - { type: object, properties: { email: { type: string, format: email } } }
        - { type: object, properties: { since: { type: [string, "null"], format: date } } }
"##;

    fn find<'a>(plan: &'a Plan, id: &str) -> &'a Request {
        plan.requests.iter().find(|r| r.id == id).unwrap_or_else(|| panic!("no {id}"))
    }

    #[test]
    fn converts_petstore() {
        let spec = parse(PETSTORE).unwrap();
        assert_eq!(default_folder(&spec), "petstore");
        let plan = plan(&spec, "specs/petstore.yaml", "petstore");
        assert_eq!(plan.source, "openapi:specs/petstore.yaml");
        assert_eq!(plan.folders.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), ["store", "pets"]);
        assert_eq!(plan.auth.as_ref().unwrap().token, "{{ petstore_token }}");

        let list = find(&plan, "pets/list-pets");
        assert_eq!(list.name, "List pets");
        assert_eq!(list.url, "{{ petstore_url }}/pets");
        assert_eq!(list.query, vec![KeyValue { name: "limit".into(), value: "20".into(), enabled: false }]);
        assert_eq!(list.headers, vec![KeyValue::new("X-Trace", "string")]);
        assert_eq!(list.auth.kind, AuthKind::Inherit);

        let create = find(&plan, "pets/create-pet");
        let body: Value = serde_json::from_str(&create.body.content).unwrap();
        assert_eq!(
            body,
            json!({"name": "Rex", "tags": ["string"], "owner": {"email": "user@example.com", "since": "2026-01-01"}})
        );

        let get = find(&plan, "pets/get-pets-petid");
        assert_eq!(get.url, "{{ petstore_url }}/pets/{{ petId }}");
        assert_eq!(get.variables, vec![KeyValue::new("petId", "7")]);
        assert_eq!(get.auth.kind, AuthKind::ApiKey);
        assert_eq!(get.auth.key_value, "{{ petstore_api_key }}");

        assert_eq!(find(&plan, "health").auth.kind, AuthKind::None);
        assert_eq!(find(&plan, "store/place-order").body.content, "item=bone\nqty=0");

        let vars = &plan.variables[0].variables;
        assert_eq!(vars[0], ("petstore_url".to_string(), Variable::Value("https://eu.pets.test/v1".into())));
        assert!(vars.contains(&("petstore_token".to_string(), Variable::Secret)));
        assert!(vars.contains(&("petstore_api_key".to_string(), Variable::Secret)));
    }

    #[test]
    fn rejects_other_documents() {
        assert!(parse("swagger: '2.0'").unwrap_err().contains("Swagger 2.0"));
        assert!(parse("{\"a\": 1}").is_err());
    }

    #[test]
    fn hoists_the_common_scheme() {
        let spec = parse(
            "openapi: 3.0.0\ninfo: {title: Swagger Petstore - OpenAPI 3.0}\npaths:\n  /a:\n    get: {security: [{oauth: []}]}\n  /b:\n    get: {security: [{key: []}, {oauth: []}]}\n  /c:\n    get: {security: [{oauth: []}]}\n  /d:\n    get: {}\ncomponents:\n  securitySchemes:\n    oauth: {type: http, scheme: bearer}\n    key: {type: apiKey, in: query, name: k}\n",
        )
        .unwrap();
        assert_eq!(default_folder(&spec), "petstore");
        let plan = plan(&spec, "x.yaml", "petstore");
        assert_eq!(plan.auth.as_ref().map(|a| a.kind), Some(AuthKind::Bearer));
        let kinds: Vec<AuthKind> = plan.requests.iter().map(|r| r.auth.kind).collect();
        assert_eq!(kinds, [AuthKind::Inherit, AuthKind::ApiKey, AuthKind::Inherit, AuthKind::None]);
    }

    #[test]
    fn relative_servers_use_the_source() {
        let spec = parse("openapi: 3.1.0\ninfo: {title: X}\nservers: [{url: /api}]\npaths: {}").unwrap();
        let plan = plan(&spec, "https://example.test/openapi.json", "x");
        assert_eq!(plan.variables[0].variables[0].1, Variable::Value("https://example.test/api".into()));
    }
}
