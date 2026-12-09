//! Watches `.paralysis/` for changes made outside the app (an editor, `git pull`,
//! a checkout) and reports the changed paths, debounced.

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::channel::mpsc::{unbounded, UnboundedReceiver};
use notify_debouncer_full::notify::{RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{new_debouncer, DebounceEventResult, Debouncer, RecommendedCache};

/// Keeps watching until dropped.
pub struct Watcher {
    _debouncer: Debouncer<RecommendedWatcher, RecommendedCache>,
}

/// Whether a change to `path` matters: everything in `.paralysis/` except `local/`,
/// which only the app writes (state, secrets, history).
pub fn is_relevant(workspace_dir: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(workspace_dir) else { return false };
    let first = relative.components().next().map(|c| c.as_os_str().to_string_lossy().into_owned());
    !matches!(first.as_deref(), Some("local") | None)
        // Temporary files of an atomic write; the rename that follows is reported.
        && !relative.file_name().is_some_and(|name| {
            let name = name.to_string_lossy();
            name.starts_with('.') && name.ends_with(".tmp")
        })
}

/// Watch `workspace_dir`. Each message is a batch of changed, relevant paths.
pub fn watch(workspace_dir: &Path) -> Result<(Watcher, UnboundedReceiver<Vec<PathBuf>>), String> {
    let (tx, rx) = unbounded();
    // The watcher reports canonical paths (e.g. /private/var on macOS).
    let root = workspace_dir.canonicalize().unwrap_or_else(|_| workspace_dir.to_path_buf());
    let filter_root = root.clone();
    let mut debouncer = new_debouncer(Duration::from_millis(250), None, move |result: DebounceEventResult| {
        let Ok(events) = result else { return };
        let mut paths: Vec<PathBuf> = events
            .into_iter()
            .flat_map(|event| event.event.paths)
            .filter(|path| is_relevant(&filter_root, path))
            .collect();
        paths.sort();
        paths.dedup();
        if !paths.is_empty() {
            tx.unbounded_send(paths).ok();
        }
    })
    .map_err(|err| err.to_string())?;
    debouncer.watch(&root, RecursiveMode::Recursive).map_err(|err| err.to_string())?;
    Ok((Watcher { _debouncer: debouncer }, rx))
}

/// Watch a repository's `.git` folder (not recursively) for what commits, staging and
/// checkouts touch: `index`, `HEAD` and the merge state.
pub fn watch_git(git_dir: &Path) -> Result<(Watcher, UnboundedReceiver<()>), String> {
    const NAMES: [&str; 4] = ["index", "HEAD", "MERGE_HEAD", "ORIG_HEAD"];
    let (tx, rx) = unbounded();
    let mut debouncer = new_debouncer(Duration::from_millis(300), None, move |result: DebounceEventResult| {
        let Ok(events) = result else { return };
        let relevant = events.iter().flat_map(|event| &event.event.paths).any(|path| {
            path.file_name().is_some_and(|name| NAMES.iter().any(|n| name.to_string_lossy() == *n))
        });
        if relevant {
            tx.unbounded_send(()).ok();
        }
    })
    .map_err(|err| err.to_string())?;
    debouncer.watch(git_dir, RecursiveMode::NonRecursive).map_err(|err| err.to_string())?;
    Ok((Watcher { _debouncer: debouncer }, rx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_local_files() {
        let dir = Path::new("/p/.paralysis");
        assert!(is_relevant(dir, Path::new("/p/.paralysis/requests/a.yaml")));
        assert!(is_relevant(dir, Path::new("/p/.paralysis/config.yaml")));
        assert!(!is_relevant(dir, Path::new("/p/.paralysis/local/state.yaml")));
        assert!(!is_relevant(dir, Path::new("/p/.paralysis")));
        assert!(!is_relevant(dir, Path::new("/elsewhere/a.yaml")));
    }

    #[test]
    fn reports_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".paralysis");
        std::fs::create_dir_all(dir.join("requests")).unwrap();
        std::fs::create_dir_all(dir.join("local")).unwrap();
        let (_watcher, mut rx) = watch(&dir).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        std::fs::write(dir.join("local/state.yaml"), "x").unwrap();
        std::fs::write(dir.join("requests/a.yaml"), "url: /a\n").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut seen = Vec::new();
        // Earlier changes (creating the folders) may arrive in a batch of their own.
        while std::time::Instant::now() < deadline && !seen.iter().any(|p: &PathBuf| p.ends_with("requests/a.yaml")) {
            if let Ok(Some(paths)) = rx.try_recv().map(Some) {
                seen.extend(paths);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(seen.iter().any(|p| p.ends_with("requests/a.yaml")), "{seen:?}");
        assert!(!seen.iter().any(|p| p.ends_with("local/state.yaml")), "{seen:?}");
    }
}
