//! Loading the request tree from `requests/`.

use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};

use crate::request::{self, Request};
use crate::{yaml, Problem};

pub const FOLDER_FILE: &str = "_folder.yaml";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeNode {
    Folder {
        /// Path relative to `requests/`, e.g. `users`.
        id: String,
        name: String,
        children: Vec<TreeNode>,
    },
    Request(Request),
    /// A request file that could not be read. Shown with its error; it never stops
    /// the rest of the workspace from loading.
    Invalid {
        id: String,
        name: String,
        file: PathBuf,
        error: String,
    },
}

impl TreeNode {
    pub fn id(&self) -> &str {
        match self {
            TreeNode::Folder { id, .. } | TreeNode::Invalid { id, .. } => id,
            TreeNode::Request(request) => &request.id,
        }
    }

    /// The file or directory name without extension: what `order:` refers to.
    fn key(&self) -> &str {
        request::default_name(self.id())
    }

    fn is_folder(&self) -> bool {
        matches!(self, TreeNode::Folder { .. })
    }
}

/// Settings from a folder's `_folder.yaml`.
#[derive(Default)]
struct FolderMeta {
    name: Option<String>,
    order: Vec<String>,
}

/// `.yaml` or `.yml`, but not `_folder.yaml`. Returns the file stem.
pub(crate) fn request_stem(file_name: &str) -> Option<&str> {
    if file_name == FOLDER_FILE || file_name == "_folder.yml" {
        return None;
    }
    file_name.strip_suffix(".yaml").or_else(|| file_name.strip_suffix(".yml"))
}

/// Load `dir` (the `requests/` directory or a folder in it). `prefix` is the folder's
/// id followed by `/`, or empty at the root. Returns the folder's display name, if its
/// `_folder.yaml` sets one, and its children.
pub(crate) fn load_folder(dir: &Path, prefix: &str, problems: &mut Vec<Problem>) -> (Option<String>, Vec<TreeNode>) {
    let meta = load_meta(dir, problems);
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            problems.push(Problem::new(dir, err.to_string()));
            return (meta.name, Vec::new());
        }
    };

    let mut nodes = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if file_name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            let id = format!("{prefix}{file_name}");
            let (name, children) = load_folder(&path, &format!("{id}/"), problems);
            nodes.push(TreeNode::Folder { name: name.unwrap_or_else(|| file_name.clone()), id, children });
        } else if let Some(stem) = request_stem(&file_name) {
            nodes.push(load_request(&path, &format!("{prefix}{stem}")));
        }
    }

    nodes.sort_by(|a, b| compare(a, b, &meta.order));
    (meta.name, nodes)
}

fn load_request(path: &Path, id: &str) -> TreeNode {
    let result = fs::read_to_string(path)
        .map_err(|err| err.to_string())
        .and_then(|text| request::parse(id, path.to_path_buf(), &text));
    match result {
        Ok(request) => TreeNode::Request(request),
        Err(error) => TreeNode::Invalid {
            id: id.to_string(),
            name: request::default_name(id).to_string(),
            file: path.to_path_buf(),
            error,
        },
    }
}

fn load_meta(dir: &Path, problems: &mut Vec<Problem>) -> FolderMeta {
    let path = dir.join(FOLDER_FILE);
    let Ok(text) = fs::read_to_string(&path) else { return FolderMeta::default() };
    let parsed = yaml::parse_mapping(&text).and_then(|map| {
        Ok(FolderMeta { name: yaml::get_string(&map, "name")?, order: yaml::get_string_list(&map, "order")? })
    });
    parsed.unwrap_or_else(|message| {
        problems.push(Problem::new(&path, message));
        FolderMeta::default()
    })
}

/// Entries named in `order:` first, in that order; then folders, then requests, each
/// alphabetically.
fn compare(a: &TreeNode, b: &TreeNode, order: &[String]) -> Ordering {
    let position = |node: &TreeNode| order.iter().position(|key| key == node.key()).unwrap_or(usize::MAX);
    position(a)
        .cmp(&position(b))
        .then_with(|| b.is_folder().cmp(&a.is_folder()))
        .then_with(|| a.key().to_lowercase().cmp(&b.key().to_lowercase()))
}

/// Find the request with `id` in `nodes` and replace it, or the invalid entry it
/// replaces. Returns false when there is none.
pub fn replace_request(nodes: &mut [TreeNode], request: &Request) -> bool {
    for node in nodes {
        match node {
            TreeNode::Folder { children, .. } => {
                if replace_request(children, request) {
                    return true;
                }
            }
            _ if node.id() == request.id => {
                *node = TreeNode::Request(request.clone());
                return true;
            }
            _ => {}
        }
    }
    false
}
