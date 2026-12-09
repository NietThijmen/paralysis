//! Splitting text into literal parts and `{{ variable }}` references.

/// One piece of a template.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Segment<'a> {
    Text(&'a str),
    /// The trimmed expression between the braces, e.g. `base_url` or `env.HOME`.
    Var {
        expr: &'a str,
        /// Byte range of the whole `{{ ... }}` in the template, for highlighting.
        start: usize,
        end: usize,
    },
}

/// Split `text` into segments. A `{{` without a closing `}}` is plain text, and so is
/// `{{ }}` with nothing in it.
pub fn parse(text: &str) -> Vec<Segment<'_>> {
    let mut segments = Vec::new();
    let mut rest_start = 0;
    let mut search_from = 0;
    while let Some(open) = text[search_from..].find("{{").map(|ix| ix + search_from) {
        let Some(close) = text[open + 2..].find("}}").map(|ix| ix + open + 2) else { break };
        let expr = text[open + 2..close].trim();
        if expr.is_empty() || expr.contains("{{") {
            search_from = open + 2;
            continue;
        }
        if open > rest_start {
            segments.push(Segment::Text(&text[rest_start..open]));
        }
        segments.push(Segment::Var { expr, start: open, end: close + 2 });
        rest_start = close + 2;
        search_from = rest_start;
    }
    if rest_start < text.len() {
        segments.push(Segment::Text(&text[rest_start..]));
    }
    segments
}

/// Whether `text` refers to any variable.
pub fn has_vars(text: &str) -> bool {
    parse(text).iter().any(|segment| matches!(segment, Segment::Var { .. }))
}

/// The variable expressions in `text`, in order.
pub fn references(text: &str) -> Vec<&str> {
    parse(text)
        .into_iter()
        .filter_map(|segment| match segment {
            Segment::Var { expr, .. } => Some(expr),
            Segment::Text(_) => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_text_and_variables() {
        let segments = parse("a {{ x }}b{{y}}");
        assert_eq!(
            segments,
            [
                Segment::Text("a "),
                Segment::Var { expr: "x", start: 2, end: 9 },
                Segment::Text("b"),
                Segment::Var { expr: "y", start: 10, end: 15 },
            ]
        );
        assert_eq!(references("{{ env.HOME }}/{{ $uuid }}"), ["env.HOME", "$uuid"]);
    }

    #[test]
    fn leaves_broken_braces_alone() {
        assert_eq!(parse("{{ open"), [Segment::Text("{{ open")]);
        assert_eq!(parse("{{ }} x"), [Segment::Text("{{ }} x")]);
        assert_eq!(parse("{ not }"), [Segment::Text("{ not }")]);
        assert_eq!(references("{{ {{ a }}"), ["a"]);
        assert!(!has_vars("plain"));
        assert!(parse("").is_empty());
    }
}
