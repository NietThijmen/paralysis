//! Which request files git sees as changed, for the sidebar's badges.
//!
//! Status is read with libgit2 (`git2`); the `git` program is never run. Only paths
//! under `.paralysis/requests/` are looked at.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use git2::{Repository, Status, StatusOptions};

/// How git sees one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mark {
    /// Changed since the last commit (staged or not).
    Modified,
    /// New and staged.
    Added,
    /// New and not known to git.
    Untracked,
    /// Has merge conflicts.
    Conflicted,
}

impl Mark {
    /// One letter for a badge.
    pub fn letter(self) -> &'static str {
        match self {
            Mark::Modified => "M",
            Mark::Added => "A",
            Mark::Untracked => "U",
            Mark::Conflicted => "C",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Mark::Modified => "Changed since the last commit",
            Mark::Added => "New, staged",
            Mark::Untracked => "New, not in git yet",
            Mark::Conflicted => "Merge conflict",
        }
    }

    /// Which of two marks a folder shows: conflicts first.
    fn rank(self) -> u8 {
        match self {
            Mark::Conflicted => 3,
            Mark::Modified => 2,
            Mark::Added => 1,
            Mark::Untracked => 0,
        }
    }
}

/// The git status of a workspace's requests.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitStatus {
    /// The repository's `.git` folder; watch its `index` and `HEAD` to follow commits
    /// and checkouts.
    pub git_dir: PathBuf,
    /// Request id (`users/get`) or folder id (`users`, for `_folder.yaml`) → mark.
    pub marks: HashMap<String, Mark>,
}

impl GitStatus {
    /// The strongest mark of `folder` and everything in it.
    pub fn folder_mark(&self, folder: &str) -> Option<Mark> {
        let prefix = format!("{folder}/");
        self.marks
            .iter()
            .filter(|(id, _)| folder.is_empty() || *id == folder || id.starts_with(&prefix))
            .map(|(_, mark)| *mark)
            .max_by_key(|mark| mark.rank())
    }
}

fn mark(status: Status) -> Option<Mark> {
    if status.is_conflicted() {
        Some(Mark::Conflicted)
    } else if status.is_wt_new() {
        Some(Mark::Untracked)
    } else if status.is_index_new() {
        Some(Mark::Added)
    } else if status.intersects(
        Status::INDEX_MODIFIED
            | Status::WT_MODIFIED
            | Status::INDEX_RENAMED
            | Status::WT_RENAMED
            | Status::INDEX_TYPECHANGE
            | Status::WT_TYPECHANGE,
    ) {
        Some(Mark::Modified)
    } else {
        None
    }
}

/// The id a path below `requests/` stands for: `users/get.yaml` → `users/get`,
/// `users/_folder.yaml` → `users`.
fn id_of(relative: &str) -> Option<String> {
    let stem = relative.strip_suffix(".yaml").or_else(|| relative.strip_suffix(".yml"))?;
    match stem.rsplit_once('/') {
        Some((folder, "_folder")) => Some(folder.to_string()),
        None if stem == "_folder" => Some(String::new()),
        _ => Some(stem.to_string()),
    }
}

/// The status of the requests of the workspace in `workspace_dir` (a `.paralysis/`
/// folder). `Ok(None)` when it is not in a git repository.
pub fn status(workspace_dir: &Path) -> Result<Option<GitStatus>, String> {
    let repo = match Repository::discover(workspace_dir) {
        Ok(repo) => repo,
        Err(err) if err.code() == git2::ErrorCode::NotFound => return Ok(None),
        Err(err) => return Err(err.message().to_string()),
    };
    let Some(workdir) = repo.workdir() else { return Ok(None) };
    let canonical = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let requests = canonical(&workspace_dir.join("requests"));
    let Ok(relative) = requests.strip_prefix(canonical(workdir)) else { return Ok(None) };
    let prefix = relative.to_string_lossy().replace('\\', "/");
    let prefix = if prefix.is_empty() { String::new() } else { format!("{prefix}/") };

    let mut options = StatusOptions::new();
    options.include_untracked(true).recurse_untracked_dirs(true).include_ignored(false);
    if !prefix.is_empty() {
        options.pathspec(&prefix);
    }
    let statuses = repo.statuses(Some(&mut options)).map_err(|err| err.message().to_string())?;
    let mut marks = HashMap::new();
    for entry in statuses.iter() {
        let (Ok(path), Some(mark)) = (entry.path(), mark(entry.status())) else { continue };
        let Some(inside) = path.strip_prefix(prefix.as_str()) else { continue };
        if let Some(id) = id_of(inside) {
            marks.insert(id, mark);
        }
    }
    Ok(Some(GitStatus { git_dir: repo.path().to_path_buf(), marks }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn marks_changed_requests() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        assert_eq!(status(&root.join(".paralysis")).unwrap(), None);

        let repo = Repository::init(root).unwrap();
        write(root, ".paralysis/requests/a.yaml", "url: /a\n");
        write(root, ".paralysis/requests/users/get.yaml", "url: /u\n");
        write(root, "README.md", "outside\n");
        // Commit everything.
        let mut index = repo.index().unwrap();
        index.add_all(["*"], git2::IndexAddOption::DEFAULT, None).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = git2::Signature::now("test", "test@example.com").unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[]).unwrap();

        write(root, ".paralysis/requests/users/get.yaml", "url: /users\n");
        write(root, ".paralysis/requests/users/_folder.yaml", "name: Users\n");
        write(root, ".paralysis/requests/new.yaml", "url: /new\n");
        write(root, "README.md", "changed\n");

        let status = status(&root.join(".paralysis")).unwrap().unwrap();
        let mut marks: Vec<_> = status.marks.iter().map(|(id, mark)| (id.as_str(), *mark)).collect();
        marks.sort_by_key(|(id, _)| id.to_string());
        assert_eq!(marks, [("new", Mark::Untracked), ("users", Mark::Untracked), ("users/get", Mark::Modified)]);
        assert_eq!(status.folder_mark("users"), Some(Mark::Modified));
        assert_eq!(status.folder_mark(""), Some(Mark::Modified));
        assert_eq!(status.folder_mark("a"), None);
    }
}
