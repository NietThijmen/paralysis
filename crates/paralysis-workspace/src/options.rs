//! Send options (`options:` in a request, `defaults:` in `config.yaml`) and the small
//! text formats they use: durations such as `30s` and sizes such as `5MB`.

use std::time::Duration;

use serde_yaml_ng::{Mapping, Value};

use crate::yaml;

/// Options that override the workspace defaults. `None` means "not set here".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub timeout: Option<Duration>,
    pub follow_redirects: Option<bool>,
    pub max_redirects: Option<u32>,
    pub verify_tls: Option<bool>,
}

impl Options {
    pub fn is_empty(&self) -> bool {
        *self == Options::default()
    }

    /// `self`, with fields it does not set taken from `base`.
    pub fn over(&self, base: &Options) -> Options {
        Options {
            timeout: self.timeout.or(base.timeout),
            follow_redirects: self.follow_redirects.or(base.follow_redirects),
            max_redirects: self.max_redirects.or(base.max_redirects),
            verify_tls: self.verify_tls.or(base.verify_tls),
        }
    }

    /// Read the option keys of `map` (an `options:` or `defaults:` mapping).
    pub(crate) fn parse(map: &Mapping) -> Result<Options, String> {
        Ok(Options {
            timeout: yaml::get_string(map, "timeout")?
                .map(|text| parse_duration(&text).map_err(|err| format!("`timeout`: {err}")))
                .transpose()?,
            follow_redirects: get_bool(map, "follow_redirects")?,
            max_redirects: yaml::get_string(map, "max_redirects")?
                .map(|text| text.parse().map_err(|_| "`max_redirects` must be a whole number".to_string()))
                .transpose()?,
            verify_tls: get_bool(map, "verify_tls")?,
        })
    }

    /// Insert the fields that are set into `map`, in the documented order.
    pub(crate) fn write(&self, map: &mut Mapping) {
        if let Some(timeout) = self.timeout {
            map.insert("timeout".into(), format_duration(timeout).into());
        }
        if let Some(flag) = self.follow_redirects {
            map.insert("follow_redirects".into(), flag.into());
        }
        if let Some(max) = self.max_redirects {
            map.insert("max_redirects".into(), max.into());
        }
        if let Some(flag) = self.verify_tls {
            map.insert("verify_tls".into(), flag.into());
        }
    }

    pub(crate) fn to_value(&self) -> Option<Value> {
        if self.is_empty() {
            return None;
        }
        let mut map = Mapping::new();
        self.write(&mut map);
        Some(Value::Mapping(map))
    }
}

pub(crate) fn get_bool(map: &Mapping, key: &str) -> Result<Option<bool>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        Some(_) => Err(format!("`{key}` must be true or false")),
    }
}

/// `30s`, `500ms`, `2m`, `1h`, or a bare number of seconds.
pub fn parse_duration(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    let split = text.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: f64 = number.parse().map_err(|_| format!("`{text}` is not a duration such as 30s or 500ms"))?;
    let seconds = match unit.trim() {
        "" | "s" | "sec" | "secs" => number,
        "ms" => number / 1000.0,
        "m" | "min" | "mins" => number * 60.0,
        "h" => number * 3600.0,
        other => return Err(format!("unknown unit `{other}` in `{text}`; use ms, s, m or h")),
    };
    Ok(Duration::from_secs_f64(seconds))
}

/// The shortest of `500ms`, `30s`, `2m` that is exact.
pub fn format_duration(duration: Duration) -> String {
    let ms = duration.as_millis();
    if ms.is_multiple_of(60_000) && ms > 0 {
        format!("{}m", ms / 60_000)
    } else if ms.is_multiple_of(1000) {
        format!("{}s", ms / 1000)
    } else {
        format!("{ms}ms")
    }
}

/// `5MB`, `512KB`, `1GB` or a bare number of bytes. Units are powers of 1024.
pub fn parse_size(text: &str) -> Result<u64, String> {
    let text = text.trim();
    let split = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: u64 = number.parse().map_err(|_| format!("`{text}` is not a size such as 5MB"))?;
    let factor = match unit.trim().to_ascii_uppercase().as_str() {
        "" | "B" => 1,
        "K" | "KB" | "KIB" => 1 << 10,
        "M" | "MB" | "MIB" => 1 << 20,
        "G" | "GB" | "GIB" => 1 << 30,
        other => return Err(format!("unknown unit `{other}` in `{text}`; use KB, MB or GB")),
    };
    Ok(number * factor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("30s").unwrap(), Duration::from_secs(30));
        assert_eq!(parse_duration("500ms").unwrap(), Duration::from_millis(500));
        assert_eq!(parse_duration("2m").unwrap(), Duration::from_secs(120));
        assert_eq!(parse_duration("10").unwrap(), Duration::from_secs(10));
        assert_eq!(parse_duration("1.5s").unwrap(), Duration::from_millis(1500));
        assert!(parse_duration("soon").is_err());
        assert!(parse_duration("3 days").is_err());
        for text in ["500ms", "30s", "2m"] {
            assert_eq!(format_duration(parse_duration(text).unwrap()), text);
        }
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size("5MB").unwrap(), 5 << 20);
        assert_eq!(parse_size("512kb").unwrap(), 512 << 10);
        assert_eq!(parse_size("100").unwrap(), 100);
        assert!(parse_size("lots").is_err());
    }

    #[test]
    fn options_layer() {
        let base = Options { timeout: Some(Duration::from_secs(30)), verify_tls: Some(true), ..Default::default() };
        let mine = Options { timeout: Some(Duration::from_secs(5)), ..Default::default() };
        let merged = mine.over(&base);
        assert_eq!(merged.timeout, Some(Duration::from_secs(5)));
        assert_eq!(merged.verify_tls, Some(true));
    }
}
