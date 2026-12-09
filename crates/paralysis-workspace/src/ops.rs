//! Creating, renaming, moving, duplicating and deleting requests and folders.
//!
//! Every operation works on the files, so git sees a rename as a rename. Names listed
//! in a parent's `_folder.yaml` `order:` follow along, and so does the request's
//! history in `local/history/`. The tree is reloaded afterwards.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_yaml_ng::Value;

use crate::request::{self, Method, Request};
use crate::tree::FOLDER_FILE;
use crate::writer::{self, write_atomic};
use crate::{yaml, Error, TreeNode, Workspace};

/// Split `a/b/c` into (`a/b`, `c`); a top-level id has an empty parent.
pub fn split_id(id: &str) -> (&str, &str) {
    id.rsplit_once('/').unwrap_or(("", id))
}

pub fn join_id(parent: &str, stem: &str) -> String {
    if parent.is_empty() {
        stem.to_string()
    } else {
        format!("{parent}/{stem}")
    }
}

/// Check a file or folder name typed by the user.
pub fn check_stem(stem: &str) -> Result<(), String> {
    let invalid = |why: &str| Err(format!("`{stem}` cannot be used as a name: {why}"));
    if stem.trim().is_empty() {
        return Err("The name is empty".into());
    }
    if stem != stem.trim() {
        return invalid("it starts or ends with a space");
    }
    if stem.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) {
        return invalid("it contains a character that is not allowed in file names");
    }
    if stem.starts_with('.') || stem.starts_with('_') {
        return invalid("names starting with `.` or `_` are reserved");
    }
    Ok(())
}

/// A name like `stem` that is not taken in `dir`: `stem`, `stem-2`, `stem-3`, ...
fn free_stem(dir: &Path, stem: &str) -> String {
    let taken = |s: &str| dir.join(s).exists() || dir.join(format!("{s}.yaml")).exists() || dir.join(format!("{s}.yml")).exists();
    if !taken(stem) {
        return stem.to_string();
    }
    (2..).map(|n| format!("{stem}-{n}")).find(|s| !taken(s)).expect("an unbounded range finds a free name")
}

/// Add `lines` (`name: value`) at the end of the `variables:` block of `text`, or a
/// new block at the end.
fn insert_variables(text: &str, lines: &[String]) -> String {
    let all: Vec<&str> = text.lines().collect();
    let Some(start) = all.iter().position(|line| line.trim_end() == "variables:") else {
        let mut out = text.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("variables:\n");
        for line in lines {
            out.push_str(&format!("  {line}\n"));
        }
        return out;
    };
    // The block runs while lines are indented (or blank / comments).
    let mut end = start + 1;
    let mut indent = None;
    for (ix, line) in all.iter().enumerate().skip(start + 1) {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let width = line.len() - line.trim_start().len();
        if width == 0 {
            break;
        }
        indent.get_or_insert(width);
        end = ix + 1;
    }
    let pad = " ".repeat(indent.unwrap_or(2));
    let mut out: Vec<String> = all[..end].iter().map(|line| line.to_string()).collect();
    out.extend(lines.iter().map(|line| format!("{pad}{line}")));
    out.extend(all[end..].iter().map(|line| line.to_string()));
    let mut text = out.join("\n");
    text.push('\n');
    text
}

impl Workspace {
    /// The directory of folder `id` (empty for the root).
    pub fn folder_path(&self, id: &str) -> PathBuf {
        let mut path = self.requests_dir();
        if !id.is_empty() {
            path.extend(id.split('/'));
        }
        path
    }

    /// The file or folder on disk for node `id`.
    fn node_path(&self, id: &str) -> Result<(PathBuf, bool), Error> {
        match TreeNode::find(&self.tree, id) {
            Some(TreeNode::Folder { .. }) => Ok((self.folder_path(id), true)),
            Some(TreeNode::Request(request)) => Ok((request.file.clone(), false)),
            Some(TreeNode::Invalid { file, .. }) => Ok((file.clone(), false)),
            None => Err(Error::Invalid { path: self.folder_path(id), message: format!("`{id}` is not in the workspace") }),
        }
    }

    /// Create an empty `GET` request named `stem` in `folder` (empty for the root).
    /// Takes `stem-2` and so on when the name is used.
    pub fn create_request(&mut self, folder: &str, stem: &str) -> Result<Request, Error> {
        let dir = self.folder_path(folder);
        check_stem(stem).map_err(|message| Error::Invalid { path: dir.clone(), message })?;
        let stem = free_stem(&dir, stem);
        let id = join_id(folder, &stem);
        let request = Request::new(&id, dir.join(format!("{stem}.yaml")), Method::Get, "");
        let saved = self.save_request(&request)?;
        self.reload()?;
        Ok(saved)
    }

    /// Save `request` (e.g. an imported one) as a new file `stem` in `folder`, taking
    /// `stem-2` and so on when the name is used. Its id and file are set here.
    pub fn add_request(&mut self, folder: &str, stem: &str, mut request: Request) -> Result<Request, Error> {
        let dir = self.folder_path(folder);
        check_stem(stem).map_err(|message| Error::Invalid { path: dir.clone(), message })?;
        let stem = free_stem(&dir, stem);
        let id = join_id(folder, &stem);
        if request.name.is_empty() || request.name == request::default_name(&request.id) {
            request.name = request::default_name(&id).to_string();
        }
        request.id = id;
        request.file = dir.join(format!("{stem}.yaml"));
        let saved = self.save_request(&request)?;
        self.reload()?;
        Ok(saved)
    }

    /// Create folder `stem` in `parent`. Returns its id.
    pub fn create_folder(&mut self, parent: &str, stem: &str) -> Result<String, Error> {
        let dir = self.folder_path(parent);
        check_stem(stem).map_err(|message| Error::Invalid { path: dir.clone(), message })?;
        let stem = free_stem(&dir, stem);
        let path = dir.join(&stem);
        fs::create_dir_all(&path).map_err(Error::io(&path))?;
        self.reload()?;
        Ok(join_id(parent, &stem))
    }

    /// Rename request or folder `id` to `new_stem` in the same folder. Returns the new id.
    pub fn rename(&mut self, id: &str, new_stem: &str) -> Result<String, Error> {
        let (parent, _) = split_id(id);
        self.relocate(id, parent, new_stem)
    }

    /// Move request or folder `id` into folder `new_parent` (empty for the root).
    pub fn move_to(&mut self, id: &str, new_parent: &str) -> Result<String, Error> {
        let (_, stem) = split_id(id);
        if new_parent == id || new_parent.starts_with(&format!("{id}/")) {
            return Err(Error::Invalid { path: self.folder_path(id), message: "A folder cannot be moved into itself".into() });
        }
        let stem = stem.to_string();
        self.relocate(id, new_parent, &stem)
    }

    fn relocate(&mut self, id: &str, new_parent: &str, new_stem: &str) -> Result<String, Error> {
        let (old_parent, old_stem) = split_id(id);
        let (from, is_folder) = self.node_path(id)?;
        let target_dir = self.folder_path(new_parent);
        check_stem(new_stem).map_err(|message| Error::Invalid { path: target_dir.clone(), message })?;
        let new_id = join_id(new_parent, new_stem);
        if new_id == id {
            return Ok(new_id);
        }
        let to = if is_folder {
            target_dir.join(new_stem)
        } else {
            let ext = from.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| "yaml".into());
            target_dir.join(format!("{new_stem}.{ext}"))
        };
        // A case-only rename on a case-insensitive disk is the same entry.
        let same_entry = from.to_string_lossy().eq_ignore_ascii_case(&to.to_string_lossy());
        if to.exists() && !same_entry {
            return Err(Error::Invalid { path: to, message: "Something with that name is already there".into() });
        }
        fs::create_dir_all(&target_dir).map_err(Error::io(&target_dir))?;
        fs::rename(&from, &to).map_err(Error::io(&from))?;

        if old_parent == new_parent {
            self.edit_order(old_parent, |order| {
                order.iter_mut().filter(|key| *key == old_stem).for_each(|key| *key = new_stem.to_string())
            })?;
        } else {
            self.edit_order(old_parent, |order| order.retain(|key| key != old_stem))?;
        }
        self.move_history(id, &new_id);
        self.reload()?;
        Ok(new_id)
    }

    /// Copy request `id` next to itself as `<stem>-copy`. A custom display name gets
    /// " copy" appended. Returns the copy.
    pub fn duplicate(&mut self, id: &str) -> Result<Request, Error> {
        let (path, is_folder) = self.node_path(id)?;
        if is_folder {
            return Err(Error::Invalid { path, message: "Only requests can be duplicated".into() });
        }
        let (parent, stem) = split_id(id);
        let dir = self.folder_path(parent);
        let new_stem = free_stem(&dir, &format!("{stem}-copy"));
        let new_id = join_id(parent, &new_stem);
        let new_path = dir.join(format!("{new_stem}.yaml"));
        let text = fs::read_to_string(&path).map_err(Error::io(&path))?;
        let mut copy = request::parse(&new_id, new_path.clone(), &text)
            .map_err(|message| Error::Invalid { path: path.clone(), message })?;
        // A file without `name` shows its file name, which the copy changes by itself.
        if copy.name != request::default_name(&new_id) {
            copy.name = format!("{} copy", copy.name);
        }
        let rendered = writer::render(&copy, Some(&text)).map_err(|message| Error::Invalid { path: path.clone(), message })?;
        write_atomic(&new_path, &rendered).map_err(Error::io(&new_path))?;
        self.edit_order(parent, |order| {
            if let Some(at) = order.iter().position(|key| key == stem) {
                order.insert(at + 1, new_stem.clone());
            }
        })?;
        self.reload()?;
        Ok(copy)
    }

    /// Delete request or folder `id` (a folder with everything in it), and its history.
    pub fn delete(&mut self, id: &str) -> Result<(), Error> {
        let (path, is_folder) = self.node_path(id)?;
        let result = if is_folder { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
        result.map_err(Error::io(&path))?;
        let (parent, stem) = split_id(id);
        self.edit_order(parent, |order| order.retain(|key| key != stem))?;
        let history = self.history_path(id);
        let _ = fs::remove_dir_all(history);
        self.reload()
    }

    /// Set `name`, `source` and `auth` in folder `id`'s `_folder.yaml` (creating the
    /// folder and file when needed); `None` leaves a key as it is. Other keys are kept.
    /// The tree is not reloaded.
    pub fn save_folder_settings(
        &self,
        id: &str,
        name: Option<&str>,
        source: Option<&str>,
        auth: Option<&crate::request::Auth>,
    ) -> Result<(), Error> {
        let dir = self.folder_path(id);
        fs::create_dir_all(&dir).map_err(Error::io(&dir))?;
        let path = dir.join(FOLDER_FILE);
        let invalid = |message: String| Error::Invalid { path: path.clone(), message };
        let existing = match fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(source) => return Err(Error::Io { path, source }),
        };
        let mut map = match &existing {
            Some(text) => yaml::parse_mapping(text).map_err(invalid)?,
            None => serde_yaml_ng::Mapping::new(),
        };
        if let Some(name) = name {
            map.insert("name".into(), Value::from(name));
        }
        if let Some(source) = source {
            map.insert("source".into(), Value::from(source));
        }
        if let Some(auth) = auth {
            match crate::request::auth_value(auth) {
                Some(value) => map.insert("auth".into(), value),
                None => map.remove("auth"),
            };
        }
        let text = serde_yaml_ng::to_string(&map).map_err(|err| invalid(err.to_string()))?;
        if existing.as_deref() != Some(text.as_str()) {
            write_atomic(&path, &text).map_err(Error::io(&path))?;
        }
        Ok(())
    }

    /// Add the variables of `vars` that environment `name` does not have yet, creating
    /// `environments/<name>.yaml` when needed. The file is edited as text, so its
    /// comments and layout are kept. Returns the names added. Not reloaded.
    pub fn add_environment_variables(&self, name: &str, vars: &[(String, crate::config::Variable)]) -> Result<Vec<String>, Error> {
        check_stem(name).map_err(|message| Error::Invalid { path: self.dir.join("environments"), message })?;
        let path = self.dir.join("environments").join(format!("{name}.yaml"));
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
            Err(source) => return Err(Error::Io { path, source }),
        };
        let have = yaml::parse_mapping(if text.trim().is_empty() { "{}" } else { &text })
            .and_then(|map| crate::config::variables(&map))
            .map_err(|message| Error::Invalid { path: path.clone(), message })?;
        let mut lines = Vec::new();
        let mut added = Vec::new();
        for (var, value) in vars {
            if have.contains_key(var) || added.contains(var) {
                continue;
            }
            let rendered = match value {
                crate::config::Variable::Secret => "!secret".to_string(),
                crate::config::Variable::Value(value) => {
                    serde_yaml_ng::to_string(value).map_err(|err| Error::Invalid { path: path.clone(), message: err.to_string() })?.trim_end().to_string()
                }
            };
            let key = serde_yaml_ng::to_string(var).map_err(|err| Error::Invalid { path: path.clone(), message: err.to_string() })?;
            lines.push(format!("{}: {rendered}", key.trim_end()));
            added.push(var.clone());
        }
        if added.is_empty() {
            return Ok(added);
        }
        let text = insert_variables(&text, &lines);
        fs::create_dir_all(path.parent().expect("an environment file has a folder")).map_err(Error::io(&path))?;
        write_atomic(&path, &text).map_err(Error::io(&path))?;
        Ok(added)
    }

    /// Change the `order:` list of folder `id`'s `_folder.yaml`, if it has one.
    fn edit_order(&self, id: &str, edit: impl FnOnce(&mut Vec<String>)) -> Result<(), Error> {
        let path = self.folder_path(id).join(FOLDER_FILE);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(source) => return Err(Error::Io { path, source }),
        };
        let invalid = |message: String| Error::Invalid { path: path.clone(), message };
        let mut map = yaml::parse_mapping(&text).map_err(invalid)?;
        let before = yaml::get_string_list(&map, "order").map_err(invalid)?;
        if before.is_empty() {
            return Ok(());
        }
        let mut order = before.clone();
        edit(&mut order);
        if order == before {
            return Ok(());
        }
        map.insert("order".into(), Value::Sequence(order.into_iter().map(Value::from).collect()));
        let text = serde_yaml_ng::to_string(&map).map_err(|err| invalid(err.to_string()))?;
        write_atomic(&path, &text).map_err(Error::io(&path))
    }

    fn history_path(&self, id: &str) -> PathBuf {
        let mut path = crate::local::local_dir(&self.dir).join("history");
        path.extend(id.split('/'));
        path
    }

    /// History is a convenience: failing to move it never fails the rename.
    fn move_history(&self, from: &str, to: &str) {
        let (from, to) = (self.history_path(from), self.history_path(to));
        if from.exists() && !to.exists() {
            if let Some(parent) = to.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::rename(from, to);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DIR_NAME;

    #[test]
    fn inserts_environment_variables() {
        let lines = vec!["b: 2".to_string(), "c: !secret".to_string()];
        assert_eq!(insert_variables("", &lines), "variables:\n  b: 2\n  c: !secret\n");
        assert_eq!(
            insert_variables("# top\nvariables:\n    a: 1 # one\n\n    # note\nother: x\n", &lines),
            "# top\nvariables:\n    a: 1 # one\n    b: 2\n    c: !secret\n\n    # note\nother: x\n"
        );
    }

    fn workspace() -> (tempfile::TempDir, Workspace) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(DIR_NAME);
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        write("requests/auth/_folder.yaml", "name: Auth\norder:\n- login\n- logout\n");
        write("requests/auth/login.yaml", "name: Log in\nmethod: POST\nurl: /login\n");
        write("requests/auth/logout.yaml", "url: /logout\n");
        write("requests/health.yaml", "url: /health\n");
        write("local/history/auth/login/1.json", "{}");
        let workspace = Workspace::load(&root).unwrap();
        (temp, workspace)
    }

    fn ids(workspace: &Workspace) -> Vec<String> {
        TreeNode::requests(&workspace.tree).iter().map(|r| r.id.clone()).collect()
    }

    #[test]
    fn create_request_and_folder() {
        let (_temp, mut ws) = workspace();
        let request = ws.create_request("auth", "refresh").unwrap();
        assert_eq!(request.id, "auth/refresh");
        assert!(request.file.is_file());
        assert_eq!(ws.create_request("auth", "refresh").unwrap().id, "auth/refresh-2");
        let folder = ws.create_folder("", "users").unwrap();
        assert_eq!(folder, "users");
        assert!(matches!(TreeNode::find(&ws.tree, "users"), Some(TreeNode::Folder { .. })));
        assert!(ws.create_request("", "_hidden").is_err());
        assert!(ws.create_request("", "a/b").is_err());
    }

    #[test]
    fn rename_keeps_order_and_history() {
        let (_temp, mut ws) = workspace();
        let new_id = ws.rename("auth/login", "sign-in").unwrap();
        assert_eq!(new_id, "auth/sign-in");
        assert_eq!(ids(&ws), ["auth/sign-in", "auth/logout", "health"]);
        let folder = fs::read_to_string(ws.folder_path("auth").join(FOLDER_FILE)).unwrap();
        assert!(folder.contains("- sign-in"), "{folder}");
        assert!(ws.dir.join("local/history/auth/sign-in/1.json").is_file());
        assert!(ws.rename("auth/sign-in", "logout").is_err());
    }

    #[test]
    fn move_and_delete() {
        let (_temp, mut ws) = workspace();
        let id = ws.move_to("auth/login", "").unwrap();
        assert_eq!(id, "login");
        let folder = fs::read_to_string(ws.folder_path("auth").join(FOLDER_FILE)).unwrap();
        assert!(!folder.contains("login"), "{folder}");
        assert!(ws.dir.join("local/history/login/1.json").is_file());
        assert!(ws.move_to("auth", "auth").is_err());

        ws.delete("auth").unwrap();
        assert_eq!(ids(&ws), ["health", "login"]);
        ws.delete("login").unwrap();
        assert!(!ws.dir.join("local/history/login").exists());
    }

    #[test]
    fn duplicate_names_the_copy() {
        let (_temp, mut ws) = workspace();
        let copy = ws.duplicate("auth/login").unwrap();
        assert_eq!(copy.id, "auth/login-copy");
        assert_eq!(copy.name, "Log in copy");
        assert_eq!(ids(&ws), ["auth/login", "auth/login-copy", "auth/logout", "health"]);
        let plain = ws.duplicate("health").unwrap();
        assert_eq!(plain.name, "health-copy");
        assert_eq!(ws.duplicate("auth/login").unwrap().id, "auth/login-copy-2");
    }
}
