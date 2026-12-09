//! What an import produces, and how it is written into a workspace.
//!
//! An import becomes one folder (`into`) whose `_folder.yaml` records the source.
//! What was written is kept in `local/imports/`, so importing the same source again
//! updates only what the user has not changed since: a field that still equals the
//! last import takes the new value, an edited field is kept.

use std::fs;
use std::path::PathBuf;

use indexmap::IndexMap;
use paralysis_workspace::config::Variable;
use paralysis_workspace::ops::join_id;
use paralysis_workspace::request::{self, Auth, AuthKind, Method};
use paralysis_workspace::{local, render_fresh, Request, TreeNode, Workspace};

/// A folder below the import folder.
#[derive(Clone, Debug)]
pub struct PlannedFolder {
    /// Relative to the import folder, e.g. `pets` or `admin/users`.
    pub id: String,
    pub name: String,
    pub auth: Option<Auth>,
}

/// Variables to add to environments.
#[derive(Clone, Debug)]
pub struct PlannedVariables {
    /// `None`: the environments the user picked (or all of them).
    pub environment: Option<String>,
    pub variables: Vec<(String, Variable)>,
}

/// Everything an import would write.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    /// Recorded as `source:` in the folder's `_folder.yaml`, e.g. `openapi:api.yaml`.
    pub source: String,
    /// The display name of the import folder.
    pub title: String,
    /// Auth of the import folder.
    pub auth: Option<Auth>,
    pub folders: Vec<PlannedFolder>,
    /// Ids relative to the import folder.
    pub requests: Vec<Request>,
    pub variables: Vec<PlannedVariables>,
    pub warnings: Vec<String>,
}

impl Plan {
    /// Make request ids unique by adding `-2`, `-3`... to repeats.
    pub(crate) fn dedupe(&mut self) {
        let mut seen = std::collections::HashSet::new();
        for request in &mut self.requests {
            let base = request.id.clone();
            let mut n = 2;
            while !seen.insert(request.id.clone()) {
                request.id = format!("{base}-{n}");
                n += 1;
            }
        }
    }
}

/// What [`apply`] did.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// The import folder.
    pub folder: String,
    pub added: Vec<String>,
    /// Requests updated from the source, with the fields kept because the user
    /// changed them.
    pub updated: Vec<(String, Vec<&'static str>)>,
    pub unchanged: Vec<String>,
    /// Requests that existed before without a record of an import; left as they are.
    pub kept: Vec<String>,
    /// Requests from the last import that the source no longer has. Not deleted.
    pub removed_upstream: Vec<String>,
    /// Environment → variables added.
    pub variables: Vec<(String, Vec<String>)>,
    pub warnings: Vec<String>,
}

impl Report {
    /// A few lines for a terminal or a notice.
    pub fn summary(&self) -> String {
        let mut lines = vec![format!(
            "{}: {} added, {} updated, {} unchanged",
            self.folder,
            self.added.len(),
            self.updated.len(),
            self.unchanged.len()
        )];
        for (id, kept) in &self.updated {
            if !kept.is_empty() {
                lines.push(format!("  {id}: kept your {}", kept.join(", ")));
            }
        }
        if !self.kept.is_empty() {
            lines.push(format!("  left as they were (not from an earlier import): {}", self.kept.join(", ")));
        }
        if !self.removed_upstream.is_empty() {
            lines.push(format!("  no longer in the source, not deleted: {}", self.removed_upstream.join(", ")));
        }
        for (env, names) in &self.variables {
            lines.push(format!("  added to environment {env}: {}", names.join(", ")));
        }
        for warning in &self.warnings {
            lines.push(format!("  warning: {warning}"));
        }
        lines.join("\n")
    }
}

/// The record of the last import into a folder.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Snapshot {
    /// Request id → the request as imported, as file text.
    requests: IndexMap<String, String>,
    /// Folder id → its name and auth, as the text of a request holding them.
    folders: IndexMap<String, String>,
}

fn snapshot_path(workspace: &Workspace, folder: &str) -> PathBuf {
    let name = if folder.is_empty() { "_root".to_string() } else { folder.replace('/', "__") };
    local::local_dir(&workspace.dir).join("imports").join(format!("{name}.json"))
}

fn folder_holder(name: &str, auth: Option<&Auth>) -> Request {
    let mut holder = Request::new("folder", PathBuf::new(), Method::Get, "");
    holder.name = name.to_string();
    holder.auth = auth.cloned().unwrap_or_default();
    holder
}

fn parse_saved(id: &str, text: &str) -> Option<Request> {
    request::parse(id, PathBuf::new(), text).ok()
}

/// Write `plan` into folder `into` (a folder id; empty for the root of `requests/`).
/// `environments` names the environments for variables without one; empty means all
/// of them, or a new `local` when there are none. The workspace is reloaded.
pub fn apply(workspace: &mut Workspace, mut plan: Plan, into: &str, environments: &[String]) -> Result<Report, String> {
    let into = into.trim_matches('/').to_string();
    if !into.is_empty() {
        for part in into.split('/') {
            paralysis_workspace::ops::check_stem(part)?;
        }
    }
    plan.dedupe();
    let snapshot_file = snapshot_path(workspace, &into);
    let old: Snapshot = fs::read(&snapshot_file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
    let mut new = Snapshot::default();
    let mut report = Report { folder: if into.is_empty() { "requests/".into() } else { into.clone() }, warnings: plan.warnings.clone(), ..Default::default() };
    let err = |err: paralysis_workspace::Error| err.to_string();

    // Folders: the import folder first, then the ones below it.
    let mut folders = vec![PlannedFolder { id: String::new(), name: plan.title.clone(), auth: plan.auth.clone() }];
    folders.extend(plan.folders.iter().cloned());
    for folder in &folders {
        let id = join_id(&into, &folder.id);
        let holder = folder_holder(&folder.name, folder.auth.as_ref());
        let text = render_fresh(&holder)?;
        let current = match TreeNode::find(&workspace.tree, &id) {
            Some(TreeNode::Folder { settings, .. }) => Some(settings.clone()),
            _ => None,
        };
        let previous = old.folders.get(&id).and_then(|text| parse_saved("folder", text));
        let (write_name, write_auth) = match (&current, &previous) {
            (None, _) => (true, true),
            (Some(current), Some(previous)) => (
                current.name.as_deref().unwrap_or_default() == previous.name || current.name.is_none(),
                current.auth == previous.auth,
            ),
            (Some(current), None) => (current.name.is_none(), current.auth.kind == AuthKind::Inherit),
        };
        let source = folder.id.is_empty().then_some(plan.source.as_str());
        let name = (write_name && !folder.name.is_empty()).then_some(folder.name.as_str());
        let auth = if write_auth { Some(folder.auth.clone().unwrap_or_default()) } else { None };
        if id.is_empty() {
            // `requests/` itself: never renamed or given a source.
            if auth.as_ref().is_some_and(|auth| auth.kind != AuthKind::Inherit) {
                workspace.save_folder_settings(&id, None, None, auth.as_ref()).map_err(err)?;
            }
        } else {
            workspace.save_folder_settings(&id, name, source, auth.as_ref()).map_err(err)?;
        }
        new.folders.insert(id, text);
    }

    // Requests.
    for planned in &plan.requests {
        let id = join_id(&into, &planned.id);
        let mut incoming = planned.clone();
        incoming.id = id.clone();
        incoming.file = PathBuf::new();
        new.requests.insert(id.clone(), render_fresh(&incoming)?);
        match TreeNode::find(&workspace.tree, &id) {
            None => {
                incoming.file = workspace.request_path(&id);
                if let Some(parent) = incoming.file.parent() {
                    fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
                }
                workspace.save_request(&incoming).map_err(err)?;
                report.added.push(id);
            }
            Some(TreeNode::Request(current)) => {
                let current = current.clone();
                let Some(previous) = old.requests.get(&id).and_then(|text| parse_saved(&id, text)) else {
                    report.kept.push(id);
                    continue;
                };
                let (merged, kept) = merge(&current, &previous, &incoming);
                if merged.same_content(&current) {
                    report.unchanged.push(id);
                } else {
                    workspace.save_request(&merged).map_err(err)?;
                    report.updated.push((id, kept));
                }
            }
            Some(_) => report.warnings.push(format!("{id} exists but is not a request; skipped")),
        }
    }
    // Requests the source dropped stay, and so does their record: if the source brings
    // one back, it merges as before.
    for (id, text) in &old.requests {
        if !new.requests.contains_key(id) && matches!(TreeNode::find(&workspace.tree, id), Some(TreeNode::Request(_))) {
            report.removed_upstream.push(id.clone());
            new.requests.insert(id.clone(), text.clone());
        }
    }

    // Environment variables.
    let targets: Vec<String> = if !environments.is_empty() {
        environments.to_vec()
    } else if workspace.environments.is_empty() {
        vec!["local".into()]
    } else {
        workspace.environments.iter().map(|env| env.name.clone()).collect()
    };
    let mut added: IndexMap<String, Vec<String>> = IndexMap::new();
    for planned in &plan.variables {
        let envs = match &planned.environment {
            Some(env) => vec![env.clone()],
            None => targets.clone(),
        };
        for env in envs {
            let names = workspace.add_environment_variables(&env, &planned.variables).map_err(err)?;
            if !names.is_empty() {
                added.entry(env).or_default().extend(names);
            }
        }
    }
    report.variables = added.into_iter().collect();

    if let Some(parent) = snapshot_file.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
    }
    let json = serde_json::to_vec_pretty(&new).map_err(|err| err.to_string())?;
    fs::write(&snapshot_file, json).map_err(|err| format!("{}: {err}", snapshot_file.display()))?;
    workspace.reload().map_err(err)?;
    Ok(report)
}

/// Three-way merge of one request: each field takes `incoming` where `current` still
/// equals `previous` (the last import), and stays as it is otherwise. Returns the
/// result and the fields kept.
pub fn merge(current: &Request, previous: &Request, incoming: &Request) -> (Request, Vec<&'static str>) {
    let mut out = current.clone();
    let mut kept = Vec::new();
    macro_rules! field {
        ($name:ident, $label:literal) => {
            if current.$name == previous.$name {
                out.$name = incoming.$name.clone();
            } else if incoming.$name != previous.$name {
                kept.push($label);
            }
        };
    }
    field!(name, "name");
    field!(method, "method");
    field!(url, "url");
    field!(description, "description");
    field!(query, "query");
    field!(headers, "headers");
    field!(auth, "auth");
    field!(body, "body");
    field!(variables, "variables");
    (out, kept)
}

/// `Some(text)` → lowercase words joined by `-`, at most `max` characters.
pub(crate) fn slug(text: &str, max: usize) -> String {
    let mut out = String::new();
    for word in text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()) {
        let word = word.to_ascii_lowercase();
        if !out.is_empty() && out.len() + 1 + word.len() > max {
            break;
        }
        if !out.is_empty() {
            out.push('-');
        }
        out.push_str(&word);
    }
    out.truncate(max.max(1));
    out.trim_end_matches('-').to_string()
}

/// A variable name: letters, digits and `_`.
pub(crate) fn var_name(text: &str) -> String {
    let name: String = text.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    if name.is_empty() { "value".into() } else { name }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paralysis_workspace::request::KeyValue;

    #[test]
    fn merges_untouched_fields() {
        let mut previous = Request::new("a", PathBuf::new(), Method::Get, "{{ api_url }}/pets");
        previous.headers = vec![KeyValue::new("X-Version", "1")];
        let mut current = previous.clone();
        current.headers.push(KeyValue::new("X-Mine", "yes"));
        let mut incoming = previous.clone();
        incoming.url = "{{ api_url }}/v2/pets".into();
        incoming.headers = vec![KeyValue::new("X-Version", "2")];

        let (merged, kept) = merge(&current, &previous, &incoming);
        assert_eq!(merged.url, "{{ api_url }}/v2/pets");
        assert_eq!(merged.headers, current.headers);
        assert_eq!(kept, vec!["headers"]);
    }

    #[test]
    fn reimport_keeps_edits() {
        let temp = tempfile::tempdir().unwrap();
        let dir = Workspace::init(temp.path()).unwrap();
        let mut ws = Workspace::load(&dir).unwrap();
        let spec = |summary: &str, path: &str| {
            let gone = if path == "/items" { "  /gone:\n    get: {operationId: gone}\n" } else { "" };
            crate::openapi::parse(&format!(
                "openapi: 3.0.0\ninfo: {{title: Shop}}\nservers: [{{url: 'https://shop.test'}}]\npaths:\n  {path}:\n    get: {{operationId: listItems, summary: {summary}}}\n{gone}"
            ))
            .unwrap()
        };

        let first = apply(&mut ws, crate::openapi::plan(&spec("Items", "/items"), "shop.yaml", "shop"), "shop", &[]).unwrap();
        assert_eq!(first.added, ["shop/list-items", "shop/gone"]);
        assert_eq!(first.variables, [("local".to_string(), vec!["shop_url".to_string()])]);
        let Some(TreeNode::Folder { settings, .. }) = TreeNode::find(&ws.tree, "shop") else { panic!("no folder") };
        assert_eq!(settings.source.as_deref(), Some("openapi:shop.yaml"));

        // The user renames the request; the spec changes its path and drops `gone`.
        let Some(TreeNode::Request(request)) = TreeNode::find(&ws.tree, "shop/list-items") else { panic!() };
        let mut edited = request.clone();
        edited.name = "My items".into();
        ws.save_request(&edited).unwrap();

        let second = apply(&mut ws, crate::openapi::plan(&spec("All items", "/v2/items"), "shop.yaml", "shop"), "shop", &[]).unwrap();
        assert_eq!(second.updated, [("shop/list-items".to_string(), vec!["name"])]);
        assert_eq!(second.removed_upstream, ["shop/gone"]);
        assert!(second.variables.is_empty());
        let Some(TreeNode::Request(request)) = TreeNode::find(&ws.tree, "shop/list-items") else { panic!() };
        assert_eq!(request.name, "My items");
        assert_eq!(request.url, "{{ shop_url }}/v2/items");
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Swagger Petstore - OpenAPI 3.0", 24), "swagger-petstore-openapi");
        assert_eq!(slug("listPets", 40), "listpets");
        assert_eq!(var_name("pet-id.x"), "pet_id_x");
    }
}
