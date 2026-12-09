//! Writing request files with the smallest diff that is practical.
//!
//! The file on disk is read again and only the fields that changed are replaced. Keys
//! this crate does not manage (`description`, `extract`, ...) and the spelling of
//! unchanged fields (a header map stays a map) are kept. Comments are not: the YAML
//! library does not keep them, so saving a hand-commented file drops its comments.

use std::fs;
use std::io;
use std::path::Path;

use serde_yaml_ng::{Mapping, Value};

use crate::request::{self, Request, KEY_ORDER};
use crate::yaml;

/// The new contents for `request`'s file, given its current text (if any).
pub(crate) fn render(request: &Request, existing: Option<&str>) -> Result<String, String> {
    let (mut map, old) = match existing {
        Some(text) => {
            let map = yaml::parse_mapping(text)?;
            // A file that no longer parses as a request is rewritten field by field.
            let old = request::parse(&request.id, request.file.clone(), text).ok();
            (map, old)
        }
        None => (Mapping::new(), None),
    };

    for (key, value) in request::field_values(request) {
        if old.as_ref().is_some_and(|old| !request::field_changed(key, old, request)) {
            continue;
        }
        match value {
            Some(value) => set_in_order(&mut map, key, value),
            None => {
                map.shift_remove(key);
            }
        }
    }

    serde_yaml_ng::to_string(&Value::Mapping(map)).map_err(|err| err.to_string())
}

/// Replace `key`'s value where it is, or insert it before the first existing key that
/// comes after it in [`KEY_ORDER`].
fn set_in_order(map: &mut Mapping, key: &str, value: Value) {
    if let Some(slot) = map.get_mut(key) {
        *slot = value;
        return;
    }
    let rank = |k: &str| KEY_ORDER.iter().position(|o| *o == k).unwrap_or(KEY_ORDER.len());
    let entries: Vec<(Value, Value)> = std::mem::take(map).into_iter().collect();
    let at = entries
        .iter()
        .position(|(k, _)| k.as_str().is_some_and(|k| rank(k) > rank(key)))
        .unwrap_or(entries.len());
    let mut value = Some(value);
    for (ix, (k, v)) in entries.into_iter().enumerate() {
        if ix == at {
            map.insert(key.into(), value.take().unwrap());
        }
        map.insert(k, v);
    }
    if let Some(value) = value {
        map.insert(key.into(), value);
    }
}

/// Write `text` to `path` through a temporary file, so a crash never leaves half a file.
pub(crate) fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let temp = path.with_file_name(format!(".{file_name}.tmp"));
    fs::write(&temp, text)?;
    fs::rename(&temp, path).inspect_err(|_| {
        let _ = fs::remove_file(&temp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::{AuthKind, BodyKind, KeyValue, Method};

    fn load(text: &str) -> Request {
        request::parse("users/create-user", "f.yaml".into(), text).unwrap()
    }

    #[test]
    fn new_file_in_key_order() {
        let mut request = Request::new("users/create-user", "f.yaml", Method::Post, "/users");
        request.name = "Create user".into();
        request.headers.push(KeyValue::new("X-Id", "{{ $uuid }}"));
        request.body.kind = BodyKind::Json;
        request.body.content = "{\n  \"a\": 1\n}\n".into();
        let text = render(&request, None).unwrap();
        assert_eq!(
            text,
            "name: Create user\nmethod: POST\nurl: /users\nheaders:\n  X-Id: '{{ $uuid }}'\nbody:\n  type: json\n  content: |\n    {\n      \"a\": 1\n    }\n"
        );
        assert_eq!(load(&text), request);
    }

    #[test]
    fn keeps_unmanaged_keys_and_unchanged_spelling() {
        let original = "method: GET\nurl: /a\ndescription: Keep me\nheaders:\n  - name: X\n    value: '1'\nextract:\n  id: body.id\n";
        let mut request = load(original);
        request.url = "/b".into();
        request.auth.kind = AuthKind::Bearer;
        request.auth.token = "t".into();
        let text = render(&request, Some(original)).unwrap();
        assert_eq!(
            text,
            "method: GET\nurl: /b\ndescription: Keep me\nheaders:\n- name: X\n  value: '1'\nauth:\n  type: bearer\n  token: t\nextract:\n  id: body.id\n"
        );
    }

    #[test]
    fn removes_fields_set_back_to_default() {
        let original = "name: Renamed\nmethod: GET\nurl: /a\nquery:\n  a: '1'\n";
        let mut request = load(original);
        request.name = "create-user".into();
        request.query.clear();
        assert_eq!(render(&request, Some(original)).unwrap(), "method: GET\nurl: /a\n");
    }

    #[test]
    fn disabled_rows_use_the_list_form() {
        let mut request = load("url: /a\n");
        request.query = vec![KeyValue::new("a", "1"), KeyValue { enabled: false, ..KeyValue::new("b", "2") }];
        let text = render(&request, Some("url: /a\n")).unwrap();
        assert_eq!(load(&text).query, request.query);
        assert!(text.contains("enabled: false"), "{text}");
    }
}
