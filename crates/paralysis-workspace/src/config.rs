//! `config.yaml`: workspace-wide settings and defaults. Every field is optional.

use indexmap::IndexMap;
use serde_yaml_ng::Value;

use crate::options::{parse_size, Options};
use crate::request::KeyValue;
use crate::yaml;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Config {
    pub name: Option<String>,
    pub defaults: Defaults,
    pub default_environment: Option<String>,
    /// Lowest-priority variables, shared by all environments.
    pub variables: IndexMap<String, Variable>,
    pub history: HistorySettings,
}

/// A variable in `config.yaml` or an environment file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Variable {
    /// Text, which may itself use `{{ other }}` variables.
    Value(String),
    /// `!secret`: declared here, but the value must come from `local/secrets.yaml`
    /// (or the OS environment through it) and is never written to a tracked file.
    Secret,
}

impl Variable {
    pub fn is_secret(&self) -> bool {
        matches!(self, Variable::Secret)
    }
}

/// `history:` in `config.yaml`: how much of `local/history/` to keep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistorySettings {
    /// Sends kept per request.
    pub keep: usize,
    /// Bodies larger than this are cut off when stored.
    pub max_body: u64,
}

impl Default for HistorySettings {
    fn default() -> Self {
        Self { keep: 20, max_body: 5 << 20 }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Defaults {
    /// Prefix for requests with a relative URL.
    pub base_url: Option<String>,
    /// Sent with every request unless the request sets the same header.
    pub headers: Vec<KeyValue>,
    /// Timeout, redirects and TLS checks; a request's `options` override these.
    pub options: Options,
}

pub fn parse(text: &str) -> Result<Config, String> {
    let map = yaml::parse_mapping(text)?;
    let mut config = Config {
        name: yaml::get_string(&map, "name")?,
        default_environment: yaml::get_string(&map, "default_environment")?,
        ..Default::default()
    };
    if let Some(defaults) = yaml::get_mapping(&map, "defaults")? {
        config.defaults.base_url = yaml::get_string(defaults, "base_url")?;
        config.defaults.headers = yaml::get_pairs(defaults, "headers")?;
        config.defaults.options = Options::parse(defaults)?;
    }
    if let Some(history) = yaml::get_mapping(&map, "history")? {
        if let Some(keep) = yaml::get_string(history, "keep")? {
            config.history.keep = keep.parse().map_err(|_| "`history.keep` must be a whole number".to_string())?;
        }
        if let Some(size) = yaml::get_string(history, "max_body")? {
            config.history.max_body = parse_size(&size).map_err(|err| format!("`history.max_body`: {err}"))?;
        }
    }
    config.variables = variables(&map)?;
    Ok(config)
}

/// The `variables` mapping of a config or environment file.
pub(crate) fn variables(map: &serde_yaml_ng::Mapping) -> Result<IndexMap<String, Variable>, String> {
    let Some(vars) = yaml::get_mapping(map, "variables")? else { return Ok(IndexMap::new()) };
    vars.iter()
        .map(|(name, value)| {
            let name = yaml::scalar(name).ok_or("variable names must be text")?;
            let variable = match value {
                Value::Null => Variable::Value(String::new()),
                Value::Tagged(tagged) if tagged.tag == "secret" => Variable::Secret,
                value => Variable::Value(
                    yaml::scalar(value).ok_or_else(|| format!("variable `{name}` must be text or `!secret`"))?,
                ),
            };
            Ok((name, variable))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_config() {
        let config = parse(
            "name: Demo\ndefaults:\n  base_url: https://api.test\n  headers:\n    Accept: application/json\ndefault_environment: local\nvariables:\n  api_version: v1\n",
        )
        .unwrap();
        assert_eq!(config.name.as_deref(), Some("Demo"));
        assert_eq!(config.defaults.base_url.as_deref(), Some("https://api.test"));
        assert_eq!(config.defaults.headers, vec![KeyValue::new("Accept", "application/json")]);
        assert_eq!(config.default_environment.as_deref(), Some("local"));
        assert_eq!(config.variables["api_version"], Variable::Value("v1".into()));
        assert_eq!(config.history, HistorySettings::default());
        let config = parse("defaults:\n  timeout: 5s\n  verify_tls: false\nhistory:\n  keep: 3\n  max_body: 1MB\n").unwrap();
        assert_eq!(config.defaults.options.timeout, Some(std::time::Duration::from_secs(5)));
        assert_eq!(config.defaults.options.verify_tls, Some(false));
        assert_eq!(config.history, HistorySettings { keep: 3, max_body: 1 << 20 });
        assert_eq!(parse("").unwrap(), Config::default());
        let config = parse("variables:\n  token: !secret\n  empty:\n  n: 3\n").unwrap();
        assert_eq!(config.variables["token"], Variable::Secret);
        assert_eq!(config.variables["empty"], Variable::Value(String::new()));
        assert_eq!(config.variables["n"], Variable::Value("3".into()));
        assert!(parse("variables:\n  list: [1]\n").unwrap_err().contains("list"));
    }
}
