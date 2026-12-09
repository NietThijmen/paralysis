//! Loading the request tree from `requests/`.

use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};

use crate::request::{self, Auth, KeyValue, Request, Scripts};
use crate::{yaml, Problem};

pub const FOLDER_FILE: &str = "_folder.yaml";

// Nodes live in one tree that is walked far more than it is moved; boxing buys nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeNode {
    Folder {
        /// Path relative to `requests/`, e.g. `users`.
        id: String,
        name: String,
        settings: FolderSettings,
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
        /// The file has git merge conflict markers.
        conflicted: bool,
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

    /// The node with `id` in this subtree.
    pub fn find<'a>(nodes: &'a [TreeNode], id: &str) -> Option<&'a TreeNode> {
        nodes.iter().find_map(|node| {
            if node.id() == id {
                return Some(node);
            }
            match node {
                TreeNode::Folder { id: folder, children, .. } if id.starts_with(&format!("{folder}/")) => {
                    TreeNode::find(children, id)
                }
                _ => None,
            }
        })
    }

    /// Every request in this subtree, depth first in display order.
    pub fn requests(nodes: &[TreeNode]) -> Vec<&Request> {
        let mut out = Vec::new();
        fn walk<'a>(nodes: &'a [TreeNode], out: &mut Vec<&'a Request>) {
            for node in nodes {
                match node {
                    TreeNode::Folder { children, .. } => walk(children, out),
                    TreeNode::Request(request) => out.push(request),
                    TreeNode::Invalid { .. } => {}
                }
            }
        }
        walk(nodes, &mut out);
        out
    }
}

/// Settings from a folder's `_folder.yaml`. Requests in the folder, and in its
/// subfolders, inherit the headers, auth, variables and scripts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderSettings {
    pub name: Option<String>,
    pub headers: Vec<KeyValue>,
    /// `Inherit` (the default) passes the parent folder's auth through.
    pub auth: Auth,
    pub variables: Vec<KeyValue>,
    pub scripts: Scripts,
    /// Explicit order of entries by file or folder name; others follow alphabetically.
    pub order: Vec<String>,
    /// Where the folder was imported from, e.g. `openapi:specs/api.yaml`.
    pub source: Option<String>,
}

impl FolderSettings {
    pub(crate) fn parse(text: &str) -> Result<FolderSettings, String> {
        let map = yaml::parse_mapping(text)?;
        Ok(FolderSettings {
            name: yaml::get_string(&map, "name")?,
            headers: yaml::get_pairs(&map, "headers")?,
            auth: request::parse_auth(&map)?,
            variables: yaml::get_pairs(&map, "variables")?,
            scripts: request::parse_scripts(&map)?,
            order: yaml::get_string_list(&map, "order")?,
            source: yaml::get_string(&map, "source")?,
        })
    }

    /// Read `dir/_folder.yaml`; a missing file is the default settings.
    pub fn load(dir: &Path) -> Result<FolderSettings, String> {
        match fs::read_to_string(dir.join(FOLDER_FILE)) {
            Ok(text) => FolderSettings::parse(&text),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(FolderSettings::default()),
            Err(err) => Err(err.to_string()),
        }
    }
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
pub(crate) fn load_folder(dir: &Path, prefix: &str, problems: &mut Vec<Problem>) -> (FolderSettings, Vec<TreeNode>) {
    let meta = load_meta(dir, problems);
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            problems.push(Problem::new(dir, err.to_string()));
            return (meta, Vec::new());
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
            let (settings, children) = load_folder(&path, &format!("{id}/"), problems);
            let name = settings.name.clone().unwrap_or_else(|| file_name.clone());
            nodes.push(TreeNode::Folder { name, id, settings, children });
        } else if let Some(stem) = request_stem(&file_name) {
            nodes.push(load_request(&path, &format!("{prefix}{stem}")));
        }
    }

    nodes.sort_by(|a, b| compare(a, b, &meta.order));
    (meta, nodes)
}

fn load_request(path: &Path, id: &str) -> TreeNode {
    let text = fs::read_to_string(path).map_err(|err| err.to_string());
    let conflicted = text.as_deref().is_ok_and(yaml::has_conflict_markers);
    match text.and_then(|text| request::parse(id, path.to_path_buf(), &text)) {
        Ok(request) => TreeNode::Request(request),
        Err(error) => TreeNode::Invalid {
            id: id.to_string(),
            name: request::default_name(id).to_string(),
            file: path.to_path_buf(),
            error,
            conflicted,
        },
    }
}

fn load_meta(dir: &Path, problems: &mut Vec<Problem>) -> FolderSettings {
    FolderSettings::load(dir).unwrap_or_else(|message| {
        problems.push(Problem::new(&dir.join(FOLDER_FILE), message));
        FolderSettings::default()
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
