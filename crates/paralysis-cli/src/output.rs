//! Formatting for the terminal: colors, sizes, durations and response bodies.

use std::io::{IsTerminal, Write};
use std::time::Duration;

/// `println!` that ends the program quietly when stdout is a closed pipe
/// (`paralysis list | head`) instead of panicking.
macro_rules! out {
    ($($arg:tt)*) => { $crate::output::write_line(format_args!($($arg)*)) };
}
pub(crate) use out;

pub fn write_line(args: std::fmt::Arguments) {
    if let Err(err) = writeln!(std::io::stdout().lock(), "{args}") {
        exit_if_closed(&err);
        eprintln!("paralysis: cannot write to stdout: {err}");
        std::process::exit(1);
    }
}

/// Exit the way a process killed by SIGPIPE would (128 + 13) when the reader of
/// stdout has gone away. Rust ignores SIGPIPE, so a closed pipe shows up as an error.
pub fn exit_if_closed(err: &std::io::Error) {
    if err.kind() == std::io::ErrorKind::BrokenPipe {
        std::process::exit(141);
    }
}

/// ANSI colors for one output stream, off when it is not a terminal or `NO_COLOR` is
/// set (<https://no-color.org>).
#[derive(Clone, Copy)]
pub struct Style {
    color: bool,
}

impl Style {
    pub fn stdout() -> Self {
        Self { color: std::io::stdout().is_terminal() && wants_color() }
    }

    pub fn stderr() -> Self {
        Self { color: std::io::stderr().is_terminal() && wants_color() }
    }

    fn paint(self, code: &str, text: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    pub fn dim(self, text: &str) -> String {
        self.paint("2", text)
    }

    pub fn bold(self, text: &str) -> String {
        self.paint("1", text)
    }

    pub fn red(self, text: &str) -> String {
        self.paint("31", text)
    }

    pub fn green(self, text: &str) -> String {
        self.paint("32", text)
    }

    /// The status code colored by class: 2xx green, 3xx cyan, 4xx yellow, 5xx red.
    pub fn status(self, status: u16, text: &str) -> String {
        let code = match status {
            200..=299 => "32",
            300..=399 => "36",
            400..=499 => "33",
            _ => "31",
        };
        self.paint(&format!("1;{code}"), text)
    }

    /// The method, padded to line up, colored like the sidebar's badges.
    pub fn method(self, method: &str) -> String {
        let code = match method {
            "GET" => "32",
            "POST" => "33",
            "PUT" | "PATCH" => "34",
            "DELETE" => "31",
            _ => "35",
        };
        // Pad before painting so escape codes do not count toward the width.
        self.paint(code, &format!("{method:<7}"))
    }
}

fn wants_color() -> bool {
    std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
}

/// `142 ms`, `1.25 s`.
pub fn duration(duration: Duration) -> String {
    let ms = duration.as_secs_f64() * 1000.0;
    if ms < 1000.0 {
        format!("{ms:.0} ms")
    } else {
        format!("{:.2} s", ms / 1000.0)
    }
}

/// `512 B`, `2.1 KB`, `3.4 MB`.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// True when the body should not be dumped on a terminal: not UTF-8, or has NUL or
/// other control bytes text does not use.
pub fn is_binary(body: &[u8]) -> bool {
    match std::str::from_utf8(body) {
        Err(_) => true,
        Ok(text) => text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\x1b')),
    }
}

/// The body re-indented when it is JSON, by content type or by shape. Key order is
/// kept. `None` when it is not JSON.
pub fn pretty_json(body: &[u8], content_type: Option<&str>) -> Option<String> {
    let text = std::str::from_utf8(body).ok()?;
    let looks_json = content_type.is_some_and(|ct| ct.contains("json"))
        || matches!(text.trim_start().as_bytes().first(), Some(b'{' | b'['));
    if !looks_json {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    serde_json::to_string_pretty(&value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_sizes_and_durations() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(1023), "1023 B");
        assert_eq!(size(2150), "2.1 KB");
        assert_eq!(size(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(duration(Duration::from_millis(142)), "142 ms");
        assert_eq!(duration(Duration::from_millis(1250)), "1.25 s");
    }

    #[test]
    fn detects_binary_and_json() {
        assert!(!is_binary(b"hello\n\tworld"));
        assert!(is_binary(&[0x89, b'P', b'N', b'G', 0, 0]));
        assert!(is_binary(b"a\0b"));
        assert_eq!(pretty_json(br#"{"b":1,"a":[2]}"#, None).unwrap(), "{\n  \"b\": 1,\n  \"a\": [\n    2\n  ]\n}");
        assert_eq!(pretty_json(b"<html>", Some("text/html")), None);
        assert_eq!(pretty_json(b"{not json", Some("application/json")), None);
    }
}
