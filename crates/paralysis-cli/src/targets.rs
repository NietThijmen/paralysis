//! Turning what the user typed (`auth/login`, `auth/`, a file path) into tree nodes.

use std::path::Path;

use paralysis_workspace::{TreeNode, Workspace};

/// How many "did you mean" suggestions to show for an unknown target.
const MAX_SUGGESTIONS: usize = 5;

/// The node `target` names. A target is a request or folder id (`auth/login`, `auth`,
/// `auth/`), `.` or `/` for the whole tree, or the path of a file or folder under
/// `requests/`, so shell completion works.
pub fn find<'a>(workspace: &'a Workspace, target: &str) -> Result<&'a TreeNode, String> {
    let id = to_id(workspace, target);
    if id.is_empty() {
        return Err("give a request or folder id, not the whole workspace".into());
    }
    if let Some(node) = lookup(&workspace.tree, &id) {
        return Ok(node);
    }
    let mut message = format!("no request or folder `{id}`");
    let suggestions = suggest(workspace, &id);
    if !suggestions.is_empty() {
        message.push_str("; did you mean ");
        message.push_str(&suggestions.iter().map(|s| format!("`{s}`")).collect::<Vec<_>>().join(", "));
        message.push('?');
    }
    message.push_str("\n  (`paralysis list` shows every request)");
    Err(message)
}

/// True when `target` means the whole tree.
pub fn is_everything(target: &str) -> bool {
    matches!(target.trim(), "." | "/" | "./")
}

/// Every request (and unreadable request file) at or below `node`, in tree order.
pub fn leaves<'a>(node: &'a TreeNode, out: &mut Vec<&'a TreeNode>) {
    match node {
        TreeNode::Folder { children, .. } => children.iter().for_each(|child| leaves(child, out)),
        leaf => out.push(leaf),
    }
}

fn to_id(workspace: &Workspace, target: &str) -> String {
    let path = Path::new(target);
    if path.exists() {
        let requests = workspace.requests_dir();
        let requests = std::fs::canonicalize(&requests).unwrap_or(requests);
        if let Ok(full) = std::fs::canonicalize(path) {
            if let Ok(rest) = full.strip_prefix(&requests) {
                let rest = if full.is_file() { rest.with_extension("") } else { rest.to_path_buf() };
                let parts: Vec<_> = rest.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
                return parts.join("/");
            }
        }
    }
    let id = target.trim().trim_matches('/');
    let id = id.strip_suffix(".yaml").or_else(|| id.strip_suffix(".yml")).unwrap_or(id);
    id.to_string()
}

fn lookup<'a>(nodes: &'a [TreeNode], id: &str) -> Option<&'a TreeNode> {
    nodes.iter().find_map(|node| {
        if node.id() == id {
            return Some(node);
        }
        match node {
            TreeNode::Folder { id: folder, children, .. } if id.starts_with(&format!("{folder}/")) => {
                lookup(children, id)
            }
            _ => None,
        }
    })
}

/// Ids that contain what was typed, or whose last part does: `login` finds
/// `auth/login`.
fn suggest(workspace: &Workspace, id: &str) -> Vec<String> {
    let needle = id.to_lowercase();
    let last = needle.rsplit('/').next().unwrap_or(&needle).to_string();
    let mut all = Vec::new();
    collect_ids(&workspace.tree, &mut all);
    let mut found: Vec<String> = all
        .iter()
        .filter(|candidate| {
            let candidate = candidate.to_lowercase();
            candidate.contains(&needle) || candidate.rsplit('/').next().is_some_and(|tail| tail.contains(&last))
        })
        .cloned()
        .collect();
    found.truncate(MAX_SUGGESTIONS);
    found
}

fn collect_ids(nodes: &[TreeNode], out: &mut Vec<String>) {
    for node in nodes {
        out.push(node.id().to_string());
        if let TreeNode::Folder { children, .. } = node {
            collect_ids(children, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn workspace() -> (tempfile::TempDir, Workspace) {
        let temp = tempfile::tempdir().unwrap();
        let dir = Workspace::init(temp.path()).unwrap();
        for (path, text) in [
            ("requests/health.yaml", "url: /health\n"),
            ("requests/auth/login.yaml", "method: POST\nurl: /login\n"),
            ("requests/auth/logout.yaml", "url: /logout\n"),
            ("requests/auth/broken.yaml", "url: [\n"),
        ] {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let workspace = Workspace::load(&dir).unwrap();
        (temp, workspace)
    }

    fn leaf_ids(node: &TreeNode) -> Vec<&str> {
        let mut out = Vec::new();
        leaves(node, &mut out);
        out.into_iter().map(TreeNode::id).collect()
    }

    #[test]
    fn finds_requests_and_folders_by_id() {
        let (_temp, ws) = workspace();
        assert_eq!(find(&ws, "health").unwrap().id(), "health");
        assert_eq!(find(&ws, "auth/login").unwrap().id(), "auth/login");
        assert_eq!(find(&ws, "auth/login.yaml").unwrap().id(), "auth/login");
        assert_eq!(leaf_ids(find(&ws, "auth/").unwrap()), ["auth/broken", "auth/login", "auth/logout"]);
        assert!(matches!(find(&ws, "auth/broken").unwrap(), TreeNode::Invalid { .. }));
    }

    #[test]
    fn finds_by_file_path() {
        let (_temp, ws) = workspace();
        let file = ws.requests_dir().join("auth/login.yaml");
        assert_eq!(find(&ws, file.to_str().unwrap()).unwrap().id(), "auth/login");
        let folder = ws.requests_dir().join("auth");
        assert_eq!(find(&ws, folder.to_str().unwrap()).unwrap().id(), "auth");
    }

    #[test]
    fn suggests_close_ids() {
        let (_temp, ws) = workspace();
        let err = find(&ws, "login").unwrap_err();
        assert!(err.contains("`auth/login`"), "{err}");
        let err = find(&ws, "nothing-like-it").unwrap_err();
        assert!(!err.contains("did you mean"), "{err}");
        assert!(is_everything("."));
    }
}
