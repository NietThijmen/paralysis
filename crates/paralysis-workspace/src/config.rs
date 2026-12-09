//! `config.yaml`: workspace-wide settings and defaults. Every field is optional.

use indexmap::IndexMap;
use serde_yaml_ng::Value;

use crate::request::KeyValue;
use crate::yaml;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Config {
    pub name: Option<String>,
    pub defaults: Defaults,
    pub default_environment: Option<String>,
    /// Lowest-priority variables, shared by all environments.
    pub variables: IndexMap<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Defaults {
    /// Prefix for requests with a relative URL.
    pub base_url: Option<String>,
    /// Sent with every request unless the request sets the same header.
    pub headers: Vec<KeyValue>,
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
    }
    config.variables = variables(&map)?;
    Ok(config)
}

/// The `variables` mapping of a config or environment file.
pub(crate) fn variables(map: &serde_yaml_ng::Mapping) -> Result<IndexMap<String, Value>, String> {
    let Some(vars) = yaml::get_mapping(map, "variables")? else { return Ok(IndexMap::new()) };
    vars.iter()
        .map(|(name, value)| {
            let name = yaml::scalar(name).ok_or("variable names must be text")?;
            Ok((name, value.clone()))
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
        assert_eq!(config.variables["api_version"], Value::from("v1"));
        assert_eq!(parse("").unwrap(), Config::default());
    }
}
