//! A Paralysis workspace on disk: the `.paralysis/` folder of a project.
//!
//! This crate finds the folder, loads `config.yaml`, the environments and the request
//! tree, and writes requests back. It knows nothing about HTTP or the UI, so the CLI
//! and tests can use it on its own.

pub mod config;
pub mod local;
pub mod ops;
pub mod options;
pub mod request;
mod tree;
mod writer;
mod yaml;

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde_yaml_ng::Value;

pub use config::{Config, Defaults, HistorySettings, Variable};
pub use local::{CachedToken, CookieJar, Secrets, State, StoredCookie};
pub use options::Options;
pub use request::{
    ApiKeyIn, Auth, AuthKind, BodyKind, FormPart, KeyValue, Method, OAuth2, OAuthGrant, Request, RequestBody, Script,
    Scripts,
};
pub use tree::{replace_request, FolderSettings, TreeNode, FOLDER_FILE};

/// The folder that marks a workspace.
pub const DIR_NAME: &str = ".paralysis";

/// Walk up from `start` to the first directory with a `.paralysis/` folder, the way git
/// finds `.git/`. Returns the `.paralysis/` folder itself.
pub fn find(start: &Path) -> Option<PathBuf> {
    start.ancestors().map(|dir| dir.join(DIR_NAME)).find(|dir| dir.is_dir())
}

/// Something in the workspace that could not be read. Loading carries on without it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub path: PathBuf,
    pub message: String,
}

impl Problem {
    fn new(path: &Path, message: impl Into<String>) -> Self {
        Self { path: path.to_path_buf(), message: message.into() }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.message)
    }
}

#[derive(Debug)]
pub enum Error {
    Io { path: PathBuf, source: io::Error },
    Invalid { path: PathBuf, message: String },
}

impl Error {
    fn io(path: &Path) -> impl FnOnce(io::Error) -> Error + '_ {
        move |source| Error::Io { path: path.to_path_buf(), source }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Error::Invalid { path, message } => write!(f, "{}: {message}", path.display()),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io { source, .. } => Some(source),
            Error::Invalid { .. } => None,
        }
    }
}

/// One file in `environments/`.
#[derive(Clone, Debug, PartialEq)]
pub struct Environment {
    /// The file name without `.yaml`.
    pub name: String,
    pub variables: IndexMap<String, Variable>,
}

#[derive(Clone, Debug)]
pub struct Workspace {
    /// The `.paralysis/` folder.
    pub dir: PathBuf,
    pub config: Config,
    /// Sorted by name.
    pub environments: Vec<Environment>,
    /// Settings from `requests/_folder.yaml`, inherited by every request.
    pub root: FolderSettings,
    pub tree: Vec<TreeNode>,
    /// `local/secrets.yaml`.
    pub secrets: Secrets,
    /// Files that could not be read. Requests that fail to load are in `tree` as
    /// [`TreeNode::Invalid`] instead.
    pub problems: Vec<Problem>,
}

impl Workspace {
    /// Load the workspace in `dir`, a `.paralysis/` folder. Only a missing folder is an
    /// error; broken files end up in [`Workspace::problems`] or as invalid tree nodes.
    pub fn load(dir: &Path) -> Result<Workspace, Error> {
        if !dir.is_dir() {
            return Err(Error::Io { path: dir.to_path_buf(), source: io::ErrorKind::NotFound.into() });
        }
        let mut problems = Vec::new();

        let config_path = dir.join("config.yaml");
        let config = match fs::read_to_string(&config_path) {
            Ok(text) => config::parse(&text).unwrap_or_else(|message| {
                problems.push(Problem::new(&config_path, message));
                Config::default()
            }),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Config::default(),
            Err(err) => {
                problems.push(Problem::new(&config_path, err.to_string()));
                Config::default()
            }
        };

        let environments = load_environments(&dir.join("environments"), &mut problems);

        let requests = dir.join("requests");
        let (root, tree) =
            if requests.is_dir() { tree::load_folder(&requests, "", &mut problems) } else { Default::default() };

        let secrets = Secrets::load(dir).unwrap_or_else(|err| {
            problems.push(Problem::new(&Secrets::path(dir), err.to_string()));
            Secrets::default()
        });

        Ok(Workspace { dir: dir.to_path_buf(), config, environments, root, tree, secrets, problems })
    }

    /// Read everything from disk again.
    pub fn reload(&mut self) -> Result<(), Error> {
        *self = Workspace::load(&self.dir)?;
        Ok(())
    }

    /// Create `.paralysis/` in `project`, with a config, a `.gitignore` for `local/`
    /// and empty `requests/` and `environments/` folders. Files that exist are kept.
    /// Returns the new folder.
    pub fn init(project: &Path) -> Result<PathBuf, Error> {
        let dir = project.join(DIR_NAME);
        for sub in ["requests", "environments"] {
            let path = dir.join(sub);
            fs::create_dir_all(&path).map_err(Error::io(&path))?;
        }
        let name = project.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "API".into());
        let files = [
            ("config.yaml", serde_yaml_ng::to_string(&serde_yaml_ng::Mapping::from_iter([
                ("name".into(), Value::from(name)),
                ("version".into(), Value::from(1)),
            ])).expect("a mapping of strings serializes")),
            (".gitignore", "local/\n".to_string()),
        ];
        for (file, text) in files {
            let path = dir.join(file);
            if !path.exists() {
                fs::write(&path, text).map_err(Error::io(&path))?;
            }
        }
        Ok(dir)
    }

    /// The project folder that holds `.paralysis/`.
    pub fn project_dir(&self) -> &Path {
        self.dir.parent().unwrap_or(&self.dir)
    }

    pub fn requests_dir(&self) -> PathBuf {
        self.dir.join("requests")
    }

    /// The name to show for the workspace: `config.yaml`'s `name`, else the project
    /// folder's name.
    pub fn display_name(&self) -> String {
        self.config.name.clone().unwrap_or_else(|| {
            self.project_dir().file_name().map_or_else(|| "Paralysis".into(), |n| n.to_string_lossy().into_owned())
        })
    }

    /// The environment to start with: `default_environment` if it exists, else the
    /// first one.
    pub fn default_environment(&self) -> Option<&Environment> {
        let named = self.config.default_environment.as_deref();
        named
            .and_then(|name| self.environments.iter().find(|env| env.name == name))
            .or_else(|| self.environments.first())
    }

    pub fn environment(&self, name: &str) -> Option<&Environment> {
        self.environments.iter().find(|env| env.name == name)
    }

    /// The settings of every folder from the root down to the one holding request
    /// `id`, root first. Folders that are not in the tree are skipped.
    pub fn folder_chain(&self, id: &str) -> Vec<(&str, &FolderSettings)> {
        let mut chain = vec![("", &self.root)];
        let mut nodes = &self.tree[..];
        let mut prefix = String::new();
        let parts: Vec<&str> = id.split('/').collect();
        for part in &parts[..parts.len().saturating_sub(1)] {
            prefix = ops::join_id(&prefix, part);
            match nodes.iter().find(|node| node.id() == prefix) {
                Some(TreeNode::Folder { id, settings, children, .. }) => {
                    chain.push((id.as_str(), settings));
                    nodes = children;
                }
                _ => break,
            }
        }
        chain
    }

    /// Names declared `!secret` in `config.yaml` or any environment.
    pub fn secret_names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = std::iter::once(&self.config.variables)
            .chain(self.environments.iter().map(|env| &env.variables))
            .flat_map(|vars| vars.iter().filter(|(_, v)| v.is_secret()).map(|(name, _)| name.as_str()))
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    /// Secrets of `environment` (and of config.yaml) that have no value in
    /// `local/secrets.yaml`.
    pub fn unset_secrets(&self, environment: Option<&str>) -> Vec<&str> {
        let env = environment.and_then(|name| self.environment(name));
        let mut names: Vec<&str> = std::iter::once(&self.config.variables)
            .chain(env.map(|env| &env.variables))
            .flat_map(|vars| vars.iter().filter(|(_, v)| v.is_secret()).map(|(name, _)| name.as_str()))
            .filter(|name| self.secrets.get(environment, name).is_none_or(|value| value.is_empty()))
            .collect();
        names.dedup();
        names
    }

    /// Where a request with `id` lives when it has no file yet.
    pub fn request_path(&self, id: &str) -> PathBuf {
        let mut path = self.requests_dir();
        path.extend(id.split('/'));
        path.set_extension("yaml");
        path
    }
}

/// The text of `request` as a new file, ignoring any file it has.
pub fn render_fresh(request: &Request) -> Result<String, String> {
    writer::render(request, None)
}

impl Workspace {
    /// The text `request` would be saved as, for showing a diff against its file.
    pub fn render_request(&self, request: &Request) -> Result<String, Error> {
        let path = if request.file.as_os_str().is_empty() { self.request_path(&request.id) } else { request.file.clone() };
        let existing = fs::read_to_string(&path).ok();
        writer::render(request, existing.as_deref()).map_err(|message| Error::Invalid { path, message })
    }

    /// Write `request` to its file, changing only the fields that differ from what is
    /// on disk, and update the tree. Returns the request as saved.
    pub fn save_request(&mut self, request: &Request) -> Result<Request, Error> {
        self.check_no_secret_values(request)?;
        let mut request = request.clone();
        if request.file.as_os_str().is_empty() {
            request.file = self.request_path(&request.id);
        }
        let path = request.file.clone();
        let existing = match fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(source) => return Err(Error::Io { path, source }),
        };
        let text = writer::render(&request, existing.as_deref())
            .map_err(|message| Error::Invalid { path: path.clone(), message })?;
        if existing.as_deref() != Some(text.as_str()) {
            writer::write_atomic(&path, &text).map_err(Error::io(&path))?;
        }
        replace_request(&mut self.tree, &request);
        Ok(request)
    }
}

impl Workspace {
    /// A tracked file must never hold a real value for a `!secret` variable: only a
    /// reference such as `{{ env.TOKEN }}` is allowed.
    fn check_no_secret_values(&self, request: &Request) -> Result<(), Error> {
        let secrets = self.secret_names();
        for row in &request.variables {
            let name = row.name.trim();
            if row.enabled && secrets.contains(&name) && !row.value.is_empty() && !row.value.contains("{{") {
                return Err(Error::Invalid {
                    path: request.file.clone(),
                    message: format!(
                        "`{name}` is a secret: put its value in .paralysis/local/secrets.yaml, not in a tracked request file"
                    ),
                });
            }
        }
        Ok(())
    }
}

fn load_environments(dir: &Path, problems: &mut Vec<Problem>) -> Vec<Environment> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut environments: Vec<Environment> = entries
        .flatten()
        .filter_map(|entry| {
            let file_name = entry.file_name().to_string_lossy().into_owned();
            let name = tree::request_stem(&file_name)?.to_string();
            if name.starts_with('.') {
                return None;
            }
            let path = entry.path();
            let variables = fs::read_to_string(&path)
                .map_err(|err| err.to_string())
                .and_then(|text| yaml::parse_mapping(&text))
                .and_then(|map| config::variables(&map));
            match variables {
                Ok(variables) => Some(Environment { name, variables }),
                Err(message) => {
                    problems.push(Problem::new(&path, message));
                    None
                }
            }
        })
        .collect();
    environments.sort_by(|a, b| a.name.cmp(&b.name));
    environments
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn ids(nodes: &[TreeNode]) -> Vec<&str> {
        nodes.iter().map(TreeNode::id).collect()
    }

    #[test]
    fn finds_the_workspace_from_a_subfolder() {
        let temp = tempfile::tempdir().unwrap();
        let dir = Workspace::init(temp.path()).unwrap();
        fs::create_dir_all(temp.path().join("src/deep")).unwrap();
        assert_eq!(find(&temp.path().join("src/deep")), Some(dir.clone()));
        assert!(dir.join(".gitignore").is_file());
        let workspace = Workspace::load(&dir).unwrap();
        assert!(workspace.problems.is_empty(), "{:?}", workspace.problems);
        assert!(workspace.tree.is_empty());
    }

    #[test]
    fn loads_the_tree_in_order() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(DIR_NAME);
        write(&root, "config.yaml", "name: Demo\ndefault_environment: staging\n");
        write(&root, "environments/local.yaml", "variables:\n  base_url: http://localhost\n");
        write(&root, "environments/staging.yaml", "variables:\n  token: !secret\n");
        write(&root, "requests/health.yaml", "url: /health\n");
        write(&root, "requests/zeta/a.yaml", "url: /a\n");
        write(&root, "requests/auth/_folder.yaml", "name: Authentication\norder: [refresh, login]\n");
        write(&root, "requests/auth/login.yaml", "method: POST\nurl: /login\n");
        write(&root, "requests/auth/logout.yaml", "url: /logout\n");
        write(&root, "requests/auth/refresh.yml", "url: /refresh\n");
        write(&root, "requests/broken.yaml", "url: [\n");
        write(&root, "requests/notes.txt", "ignored");

        let workspace = Workspace::load(&root).unwrap();
        assert_eq!(workspace.display_name(), "Demo");
        assert_eq!(workspace.default_environment().unwrap().name, "staging");
        assert_eq!(ids(&workspace.tree), ["auth", "zeta", "broken", "health"]);
        let TreeNode::Folder { name, children, .. } = &workspace.tree[0] else { panic!() };
        assert_eq!(name, "Authentication");
        assert_eq!(ids(children), ["auth/refresh", "auth/login", "auth/logout"]);
        assert!(matches!(workspace.tree[2], TreeNode::Invalid { .. }));
    }

    #[test]
    fn saves_and_reloads() {
        let temp = tempfile::tempdir().unwrap();
        let root = Workspace::init(temp.path()).unwrap();
        write(&root, "requests/users/get.yaml", "# a comment\nurl: /users/1\n");
        let mut workspace = Workspace::load(&root).unwrap();
        let TreeNode::Folder { children, .. } = &workspace.tree[0] else { panic!() };
        let TreeNode::Request(request) = &children[0] else { panic!() };

        let mut edited = request.clone();
        edited.method = Method::Delete;
        workspace.save_request(&edited).unwrap();
        assert_eq!(fs::read_to_string(root.join("requests/users/get.yaml")).unwrap(), "method: DELETE\nurl: /users/1\n");

        let reloaded = Workspace::load(&root).unwrap();
        assert_eq!(reloaded.tree, workspace.tree);

        let new = Request::new("users/new", "", Method::Post, "/users");
        let saved = workspace.save_request(&new).unwrap();
        assert_eq!(saved.file, root.join("requests/users/new.yaml"));
        assert_eq!(fs::read_to_string(&saved.file).unwrap(), "method: POST\nurl: /users\n");
    }

    /// The demo workspace checked into this repository loads cleanly.
    #[test]
    fn repository_workspace_loads() {
        fn check(nodes: &[TreeNode]) -> usize {
            nodes
                .iter()
                .map(|node| match node {
                    TreeNode::Folder { children, .. } => check(children),
                    TreeNode::Request(_) => 1,
                    TreeNode::Invalid { id, error, .. } => panic!("{id}: {error}"),
                })
                .sum()
        }
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(DIR_NAME);
        let workspace = Workspace::load(&dir).unwrap();
        assert!(workspace.problems.is_empty(), "{:?}", workspace.problems);
        assert_eq!(ids(&workspace.tree), ["basics", "auth", "chaining", "scripts", "debugging", "imported", "health"]);
        assert_eq!(check(&workspace.tree), 24);
    }
}
