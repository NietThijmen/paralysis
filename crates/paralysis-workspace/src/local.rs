//! Per-developer files in `.paralysis/local/`, which git ignores: personal secrets and
//! app state (the active environment, runtime variables, cached tokens, UI layout).
//!
//! These files are not reviewed in diffs, so they are written whole with serde.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::writer::write_atomic;
use crate::Error;

/// The folder for untracked, per-developer files.
pub fn local_dir(workspace_dir: &Path) -> PathBuf {
    workspace_dir.join("local")
}

fn read_yaml<T: Default + for<'de> Deserialize<'de>>(path: &Path) -> Result<T, Error> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(T::default()),
        Ok(text) => serde_yaml_ng::from_str(&text)
            .map_err(|err| Error::Invalid { path: path.to_path_buf(), message: err.to_string() }),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(source) => Err(Error::Io { path: path.to_path_buf(), source }),
    }
}

fn write_yaml<T: Serialize>(path: &Path, value: &T, header: &str) -> Result<(), Error> {
    let text = serde_yaml_ng::to_string(value)
        .map_err(|err| Error::Invalid { path: path.to_path_buf(), message: err.to_string() })?;
    write_atomic(path, &format!("{header}{text}")).map_err(|source| Error::Io { path: path.to_path_buf(), source })
}

/// `local/secrets.yaml`: personal variable values that must never be committed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Secrets {
    /// Applies to every environment.
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    pub global: IndexMap<String, String>,
    /// Applies only to the named environment; overrides `global`.
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    pub environments: IndexMap<String, IndexMap<String, String>>,
}

impl Secrets {
    pub fn path(workspace_dir: &Path) -> PathBuf {
        local_dir(workspace_dir).join("secrets.yaml")
    }

    pub fn load(workspace_dir: &Path) -> Result<Secrets, Error> {
        read_yaml(&Secrets::path(workspace_dir))
    }

    pub fn save(&self, workspace_dir: &Path) -> Result<(), Error> {
        write_yaml(&Secrets::path(workspace_dir), self, "# Personal values; .paralysis/local/ is not tracked by git.\n")
    }

    /// The value for `name` in `environment`: the environment's own, else the global one.
    pub fn get(&self, environment: Option<&str>, name: &str) -> Option<&str> {
        environment
            .and_then(|env| self.environments.get(env))
            .and_then(|vars| vars.get(name))
            .or_else(|| self.global.get(name))
            .map(String::as_str)
    }

    /// Set `name` for one environment, or globally when `environment` is `None`.
    pub fn set(&mut self, environment: Option<&str>, name: &str, value: String) {
        let vars = match environment {
            Some(env) => self.environments.entry(env.to_string()).or_default(),
            None => &mut self.global,
        };
        vars.insert(name.to_string(), value);
    }
}

/// An OAuth 2 access token fetched for a request or folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CachedToken {
    pub access_token: String,
    /// Seconds since the Unix epoch; `None` when the server gave no lifetime.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
}

/// The key runtime variables are kept under when no environment is selected.
pub const NO_ENVIRONMENT: &str = "_";

/// `local/state.yaml`: what the app remembers between runs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// The selected environment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    /// The request open in the editor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected: Option<String>,
    /// Collapsed folders in the sidebar.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub collapsed: Vec<String>,
    /// Save edits automatically.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub autosave: bool,
    /// A theme id (`dark`, `light`, `catppuccin-mocha`, `dracula`, …; see the UI's
    /// `THEMES`), or unset to follow the system.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Values set by `extract` and scripts, per environment ([`NO_ENVIRONMENT`] when
    /// none is selected).
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    pub runtime: IndexMap<String, IndexMap<String, String>>,
    /// OAuth 2 tokens by a key made from the token URL, client and scope.
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    pub tokens: IndexMap<String, CachedToken>,
}

impl State {
    pub fn path(workspace_dir: &Path) -> PathBuf {
        local_dir(workspace_dir).join("state.yaml")
    }

    /// Load the state; a broken file is reported and treated as empty, since it holds
    /// nothing that cannot be recreated.
    pub fn load(workspace_dir: &Path) -> (State, Option<Error>) {
        match read_yaml(&State::path(workspace_dir)) {
            Ok(state) => (state, None),
            Err(err) => (State::default(), Some(err)),
        }
    }

    pub fn save(&self, workspace_dir: &Path) -> Result<(), Error> {
        write_yaml(&State::path(workspace_dir), self, "")
    }

    pub(crate) fn env_key(environment: Option<&str>) -> &str {
        environment.unwrap_or(NO_ENVIRONMENT)
    }

    /// The runtime variables of `environment`.
    pub fn runtime(&self, environment: Option<&str>) -> Option<&IndexMap<String, String>> {
        self.runtime.get(State::env_key(environment))
    }

    pub fn set_runtime(&mut self, environment: Option<&str>, name: &str, value: String) {
        self.runtime.entry(State::env_key(environment).to_string()).or_default().insert(name.to_string(), value);
    }

    /// Forget the runtime variables of `environment`, or of all when `None`.
    pub fn clear_runtime(&mut self, environment: Option<Option<&str>>) {
        match environment {
            Some(env) => {
                self.runtime.shift_remove(State::env_key(env));
            }
            None => self.runtime.clear(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_round_trip_and_priority() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(local_dir(temp.path())).unwrap();
        fs::write(
            Secrets::path(temp.path()),
            "global:\n  email: me@x\n  token: g\nenvironments:\n  staging:\n    token: s\n",
        )
        .unwrap();
        let mut secrets = Secrets::load(temp.path()).unwrap();
        assert_eq!(secrets.get(Some("staging"), "token"), Some("s"));
        assert_eq!(secrets.get(Some("staging"), "email"), Some("me@x"));
        assert_eq!(secrets.get(Some("prod"), "token"), Some("g"));
        assert_eq!(secrets.get(None, "missing"), None);
        secrets.set(Some("prod"), "token", "p".into());
        secrets.save(temp.path()).unwrap();
        assert_eq!(Secrets::load(temp.path()).unwrap(), secrets);
    }

    #[test]
    fn state_round_trip() {
        let temp = tempfile::tempdir().unwrap();
        let (state, err) = State::load(temp.path());
        assert!(err.is_none());
        assert_eq!(state, State::default());

        let mut state = State { environment: Some("local".into()), autosave: true, ..Default::default() };
        state.set_runtime(Some("local"), "token", "abc".into());
        state.set_runtime(None, "id", "1".into());
        state.save(temp.path()).unwrap();
        let (loaded, _) = State::load(temp.path());
        assert_eq!(loaded, state);
        assert_eq!(loaded.runtime(Some("local")).unwrap()["token"], "abc");
        assert_eq!(loaded.runtime(None).unwrap()["id"], "1");

        let mut cleared = loaded.clone();
        cleared.clear_runtime(Some(Some("local")));
        assert!(cleared.runtime(Some("local")).is_none());
        assert!(cleared.runtime(None).is_some());

        fs::write(State::path(temp.path()), "runtime: [").unwrap();
        let (broken, err) = State::load(temp.path());
        assert!(err.is_some());
        assert_eq!(broken, State::default());
    }
}

/// One cookie in the jar.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoredCookie {
    pub name: String,
    pub value: String,
    /// The host it belongs to, lowercase, without a leading dot.
    pub domain: String,
    /// Sent only to `domain` itself, not its subdomains (no `Domain` attribute).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub host_only: bool,
    pub path: String,
    /// Unix seconds; `None` for a session cookie.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires: Option<i64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub secure: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub http_only: bool,
}

/// `local/cookies.yaml`: cookies set by responses, per environment ([`NO_ENVIRONMENT`]
/// when none is selected), sent back on matching requests.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CookieJar {
    pub environments: IndexMap<String, Vec<StoredCookie>>,
}

impl CookieJar {
    pub fn path(workspace_dir: &Path) -> PathBuf {
        local_dir(workspace_dir).join("cookies.yaml")
    }

    pub fn load(workspace_dir: &Path) -> Result<Self, Error> {
        read_yaml(&Self::path(workspace_dir))
    }

    pub fn save(&self, workspace_dir: &Path) -> Result<(), Error> {
        write_yaml(
            &Self::path(workspace_dir),
            self,
            "# Cookies set by responses, per environment. Not committed; delete to clear.\n",
        )
    }

    /// The cookies of `environment`.
    pub fn cookies(&self, environment: Option<&str>) -> &[StoredCookie] {
        self.environments.get(State::env_key(environment)).map_or(&[], Vec::as_slice)
    }

    pub fn cookies_mut(&mut self, environment: Option<&str>) -> &mut Vec<StoredCookie> {
        self.environments.entry(State::env_key(environment).to_string()).or_default()
    }

    /// Forget the cookies of `environment`.
    pub fn clear(&mut self, environment: Option<&str>) {
        self.environments.shift_remove(State::env_key(environment));
    }
}
