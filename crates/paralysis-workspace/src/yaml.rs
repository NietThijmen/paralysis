//! Small helpers for reading hand-written YAML with useful error messages.

use serde_yaml_ng::{Mapping, Value};

use crate::request::KeyValue;

/// Parse a document whose top level is a mapping. An empty file is an empty mapping.
pub(crate) fn has_conflict_markers(text: &str) -> bool {
    text.lines().any(|line| line.starts_with("<<<<<<<") || line.starts_with(">>>>>>>"))
}

pub(crate) fn parse_mapping(text: &str) -> Result<Mapping, String> {
    if has_conflict_markers(text) {
        return Err("the file has unresolved git merge conflict markers".into());
    }
    let mut value: Value = serde_yaml_ng::from_str(text).map_err(|err| err.to_string())?;
    value.apply_merge().map_err(|err| err.to_string())?;
    match value {
        Value::Null => Ok(Mapping::new()),
        Value::Mapping(map) => Ok(map),
        _ => Err("expected a mapping of keys to values at the top level".into()),
    }
}

/// A scalar as text: strings, numbers and booleans. `None` when missing or null.
pub(crate) fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

pub(crate) fn get_string(map: &Mapping, key: &str) -> Result<Option<String>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => scalar(value).map(Some).ok_or_else(|| format!("`{key}` must be text")),
    }
}

pub(crate) fn get_mapping<'a>(map: &'a Mapping, key: &str) -> Result<Option<&'a Mapping>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Mapping(inner)) => Ok(Some(inner)),
        Some(_) => Err(format!("`{key}` must be a mapping")),
    }
}

pub(crate) fn get_string_list(map: &Mapping, key: &str) -> Result<Vec<String>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Sequence(items)) => items
            .iter()
            .map(|item| scalar(item).ok_or_else(|| format!("`{key}` must be a list of names")))
            .collect(),
        Some(_) => Err(format!("`{key}` must be a list")),
    }
}

/// `query` or `headers`: a mapping of name to value, or a list of
/// `{ name, value, enabled }` so disabled rows and repeated names can be kept.
pub(crate) fn get_pairs(map: &Mapping, key: &str) -> Result<Vec<KeyValue>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Mapping(pairs)) => pairs
            .iter()
            .map(|(name, value)| {
                let name = scalar(name).ok_or_else(|| format!("`{key}` names must be text"))?;
                let value = match value {
                    Value::Null => String::new(),
                    value => scalar(value).ok_or_else(|| format!("`{key}.{name}` must be text"))?,
                };
                Ok(KeyValue::new(name, value))
            })
            .collect(),
        Some(Value::Sequence(rows)) => rows
            .iter()
            .map(|row| {
                let Value::Mapping(row) = row else {
                    return Err(format!("each entry of `{key}` must be a mapping with `name` and `value`"));
                };
                let enabled = match row.get("enabled") {
                    None | Some(Value::Null) => true,
                    Some(Value::Bool(flag)) => *flag,
                    Some(_) => return Err(format!("`enabled` in `{key}` must be true or false")),
                };
                Ok(KeyValue {
                    name: get_string(row, "name")?.unwrap_or_default(),
                    value: get_string(row, "value")?.unwrap_or_default(),
                    enabled,
                })
            })
            .collect(),
        Some(_) => Err(format!("`{key}` must be a mapping or a list")),
    }
}

/// The YAML for a table: a plain mapping when every row is enabled and every name is
/// used once, the list form otherwise. `None` when there are no rows.
pub(crate) fn pairs_value(rows: &[KeyValue]) -> Option<Value> {
    let rows: Vec<&KeyValue> = rows.iter().filter(|row| !row.is_blank()).collect();
    if rows.is_empty() {
        return None;
    }
    let unique = rows.iter().enumerate().all(|(ix, row)| rows[..ix].iter().all(|earlier| earlier.name != row.name));
    if unique && rows.iter().all(|row| row.enabled) {
        let map = rows.iter().map(|row| (Value::from(row.name.clone()), Value::from(row.value.clone()))).collect();
        return Some(Value::Mapping(map));
    }
    let list = rows
        .iter()
        .map(|row| {
            let mut entry = Mapping::new();
            entry.insert("name".into(), row.name.clone().into());
            entry.insert("value".into(), row.value.clone().into());
            if !row.enabled {
                entry.insert("enabled".into(), false.into());
            }
            Value::Mapping(entry)
        })
        .collect();
    Some(Value::Sequence(list))
}
