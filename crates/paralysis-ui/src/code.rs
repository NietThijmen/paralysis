//! Small, forgiving syntax support for request and response bodies: token colors for
//! JSON, XML/HTML and GraphQL, `{{ variable }}` spans, and formatters for XML and
//! GraphQL. It is meant for display, so broken input degrades to plain text instead
//! of failing.

use std::ops::Range;

use gpui::{div, prelude::*, Hsla};

use crate::model::BodyKind;
use crate::theme::Theme;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    Plain,
    Json,
    Xml,
    GraphQl,
}

impl Language {
    pub fn for_body(kind: BodyKind) -> Self {
        match kind {
            BodyKind::Json => Language::Json,
            BodyKind::Xml => Language::Xml,
            BodyKind::GraphQl => Language::GraphQl,
            _ => Language::Plain,
        }
    }

    /// From a response's content type.
    pub fn for_content_type(content_type: &str) -> Self {
        let content_type = content_type.to_ascii_lowercase();
        if content_type.contains("json") {
            Language::Json
        } else if content_type.contains("xml") || content_type.contains("html") {
            Language::Xml
        } else if content_type.contains("graphql") {
            Language::GraphQl
        } else {
            Language::Plain
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    Key,
    String,
    Number,
    Keyword,
    Punctuation,
    Comment,
    Variable,
    /// A variable that does not resolve.
    VariableError,
}

impl Token {
    pub fn color(self, theme: &Theme) -> Hsla {
        match self {
            Token::Key => theme.syntax_key,
            Token::String => theme.syntax_string,
            Token::Number => theme.syntax_number,
            Token::Keyword => theme.syntax_keyword,
            Token::Punctuation => theme.syntax_punctuation,
            Token::Comment => theme.syntax_comment,
            Token::Variable => theme.syntax_variable,
            Token::VariableError => theme.syntax_variable_error,
        }
    }
}

pub type Spans = Vec<(Range<usize>, Token)>;

/// Colored spans of `text`, sorted and not overlapping. `{{ variables }}` win over
/// the language's own tokens; `is_known` decides their color.
pub fn spans(language: Language, text: &str, is_known: Option<&dyn Fn(&str) -> bool>) -> Spans {
    let base = match language {
        Language::Plain => Vec::new(),
        Language::Json => json(text),
        Language::Xml => xml(text),
        Language::GraphQl => graphql(text),
    };
    let vars: Spans = paralysis_vars::template::parse(text)
        .into_iter()
        .filter_map(|segment| match segment {
            paralysis_vars::Segment::Var { expr, start, end } => {
                let known = is_known.is_none_or(|is_known| is_known(expr));
                Some((start..end, if known { Token::Variable } else { Token::VariableError }))
            }
            paralysis_vars::Segment::Text(_) => None,
        })
        .collect();
    if vars.is_empty() {
        return base;
    }
    // Cut the language's spans around the variables.
    let mut out = Vec::with_capacity(base.len() + vars.len());
    for (range, token) in base {
        let mut start = range.start;
        for (var, _) in vars.iter().filter(|(var, _)| var.start < range.end && var.end > range.start) {
            if var.start > start {
                out.push((start..var.start, token));
            }
            start = start.max(var.end);
        }
        if start < range.end {
            out.push((start..range.end, token));
        }
    }
    out.extend(vars.iter().cloned());
    out.sort_by_key(|(range, _)| range.start);
    out
}

fn string_end(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b if b == quote => return i + 1,
            // An unterminated string ends with its line.
            b'\n' => return i,
            _ => i += 1,
        }
    }
    bytes.len()
}

fn json(text: &str) -> Spans {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                let end = string_end(bytes, i, b'"');
                let next = bytes[end..].iter().find(|b| !b.is_ascii_whitespace());
                out.push((i..end, if next == Some(&b':') { Token::Key } else { Token::String }));
                i = end;
            }
            b'-' | b'0'..=b'9' => {
                let end = i + bytes[i..]
                    .iter()
                    .position(|b| !matches!(b, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9'))
                    .unwrap_or(bytes.len() - i);
                out.push((i..end, Token::Number));
                i = end;
            }
            b'{' | b'}' | b'[' | b']' | b':' | b',' => {
                out.push((i..i + 1, Token::Punctuation));
                i += 1;
            }
            b't' | b'f' | b'n' => {
                let word = ["true", "false", "null"].into_iter().find(|w| text[i..].starts_with(w));
                match word {
                    Some(word) => {
                        out.push((i..i + word.len(), Token::Keyword));
                        i += word.len();
                    }
                    None => i += 1,
                }
            }
            _ => i += 1,
        }
    }
    out
}

fn xml(text: &str) -> Spans {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"<!--") {
            let end = text[i..].find("-->").map_or(bytes.len(), |e| i + e + 3);
            out.push((i..end, Token::Comment));
            i = end;
            continue;
        }
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        // A tag: `<`, `</`, `<?`, `<!`, then a name, attributes and `>`.
        let mut j = i + 1;
        while j < bytes.len() && matches!(bytes[j], b'/' | b'?' | b'!') {
            j += 1;
        }
        out.push((i..j, Token::Punctuation));
        let name_end = j + bytes[j..].iter().position(|b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/')).unwrap_or(bytes.len() - j);
        if name_end > j {
            out.push((j..name_end, Token::Key));
        }
        j = name_end;
        while j < bytes.len() && bytes[j] != b'>' {
            match bytes[j] {
                b'"' | b'\'' => {
                    let end = string_end(bytes, j, bytes[j]);
                    out.push((j..end, Token::String));
                    j = end;
                }
                b'=' | b'/' | b'?' => {
                    out.push((j..j + 1, Token::Punctuation));
                    j += 1;
                }
                b if b.is_ascii_whitespace() => j += 1,
                _ => {
                    let end = j + bytes[j..]
                        .iter()
                        .position(|b| b.is_ascii_whitespace() || matches!(b, b'=' | b'>' | b'/'))
                        .unwrap_or(bytes.len() - j);
                    out.push((j..end, Token::Keyword));
                    j = end;
                }
            }
        }
        if j < bytes.len() {
            out.push((j..j + 1, Token::Punctuation));
            j += 1;
        }
        i = j;
    }
    out
}

const GRAPHQL_KEYWORDS: [&str; 10] =
    ["query", "mutation", "subscription", "fragment", "on", "true", "false", "null", "type", "input"];

fn graphql(text: &str) -> Spans {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'#' => {
                let end = text[i..].find('\n').map_or(bytes.len(), |e| i + e);
                out.push((i..end, Token::Comment));
                i = end;
            }
            b'"' => {
                let end = string_end(bytes, i, b'"');
                out.push((i..end, Token::String));
                i = end;
            }
            b'$' => {
                let end = i + 1 + bytes[i + 1..].iter().position(|b| !(b.is_ascii_alphanumeric() || *b == b'_')).unwrap_or(bytes.len() - i - 1);
                out.push((i..end, Token::Number));
                i = end;
            }
            b'-' | b'0'..=b'9' => {
                let end = i + 1 + bytes[i + 1..].iter().position(|b| !(b.is_ascii_digit() || *b == b'.')).unwrap_or(bytes.len() - i - 1);
                out.push((i..end, Token::Number));
                i = end;
            }
            b'{' | b'}' | b'(' | b')' | b'[' | b']' | b':' | b'!' | b'=' | b'@' | b',' | b'|' => {
                out.push((i..i + 1, Token::Punctuation));
                i += 1;
            }
            b if b.is_ascii_alphabetic() || b == b'_' => {
                let end = i + bytes[i..].iter().position(|b| !(b.is_ascii_alphanumeric() || *b == b'_')).unwrap_or(bytes.len() - i);
                let word = &text[i..end];
                let next = bytes[end..].iter().find(|b| !b.is_ascii_whitespace());
                let token = if GRAPHQL_KEYWORDS.contains(&word) {
                    Some(Token::Keyword)
                } else if next == Some(&b':') {
                    Some(Token::Key)
                } else {
                    None
                };
                if let Some(token) = token {
                    out.push((i..end, token));
                }
                i = end;
            }
            _ => i += 1,
        }
    }
    out
}

/// Re-indent XML or HTML. Text-only elements stay on one line.
pub fn format_xml(text: &str) -> Result<String, String> {
    #[derive(PartialEq)]
    enum Piece<'a> {
        Open(&'a str),
        Close(&'a str),
        Empty(&'a str),
        Text(&'a str),
    }
    let mut pieces = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        if let Some(stripped) = rest.strip_prefix('<') {
            let end = if rest.starts_with("<!--") {
                rest.find("-->").map(|e| e + 3)
            } else {
                stripped.find('>').map(|e| e + 2)
            }
            .ok_or("A tag is not closed with >")?;
            let tag = &rest[..end];
            let piece = if tag.starts_with("</") {
                Piece::Close(tag)
            } else if tag.ends_with("/>") || tag.starts_with("<?") || tag.starts_with("<!") || is_void(tag) {
                Piece::Empty(tag)
            } else {
                Piece::Open(tag)
            };
            pieces.push(piece);
            rest = &rest[end..];
        } else {
            let end = rest.find('<').unwrap_or(rest.len());
            let piece = rest[..end].trim();
            if !piece.is_empty() {
                pieces.push(Piece::Text(piece));
            }
            rest = &rest[end..];
        }
    }
    let mut out = String::new();
    let mut depth = 0usize;
    let mut i = 0;
    let line = |out: &mut String, depth: usize, text: &str| {
        out.push_str(&"  ".repeat(depth));
        out.push_str(text);
        out.push('\n');
    };
    while i < pieces.len() {
        match (&pieces[i], pieces.get(i + 1), pieces.get(i + 2)) {
            (Piece::Open(open), Some(Piece::Text(text)), Some(Piece::Close(close))) => {
                line(&mut out, depth, &format!("{open}{text}{close}"));
                i += 3;
                continue;
            }
            (Piece::Open(open), Some(Piece::Close(close)), _) => {
                line(&mut out, depth, &format!("{open}{close}"));
                i += 2;
                continue;
            }
            (Piece::Open(tag), ..) => {
                line(&mut out, depth, tag);
                depth += 1;
            }
            (Piece::Close(tag), ..) => {
                depth = depth.saturating_sub(1);
                line(&mut out, depth, tag);
            }
            (Piece::Empty(tag), ..) | (Piece::Text(tag), ..) => line(&mut out, depth, tag),
        }
        i += 1;
    }
    Ok(out.trim_end().to_string())
}

/// HTML elements that never have a closing tag.
fn is_void(tag: &str) -> bool {
    const VOID: [&str; 14] =
        ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];
    let name: String = tag[1..].chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
    VOID.contains(&name.as_str())
}

/// Re-indent a GraphQL document: one field per line, two spaces per level.
pub fn format_graphql(text: &str) -> String {
    let mut tokens: Vec<String> = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() || b == b',' {
            i += 1;
        } else if b == b'#' {
            let end = text[i..].find('\n').map_or(bytes.len(), |e| i + e);
            tokens.push(text[i..end].to_string());
            i = end;
        } else if b == b'"' {
            let end = string_end(bytes, i, b'"');
            tokens.push(text[i..end].to_string());
            i = end;
        } else if matches!(b, b'{' | b'}' | b'(' | b')' | b':' | b'!' | b'=' | b'[' | b']' | b'@' | b'|') {
            tokens.push((b as char).to_string());
            i += 1;
        } else {
            let end = i + bytes[i..]
                .iter()
                .position(|c| c.is_ascii_whitespace() || b",{}():!=[]@|#\"".contains(c))
                .unwrap_or(bytes.len() - i);
            tokens.push(text[i..end].to_string());
            i = end.max(i + 1);
        }
    }
    let mut out = String::new();
    let mut depth = 0usize;
    let mut parens = 0usize;
    let mut previous: Option<&str> = None;
    let newline = |out: &mut String, depth: usize| {
        while out.ends_with(' ') {
            out.pop();
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&"  ".repeat(depth));
    };
    for token in &tokens {
        let token = token.as_str();
        match token {
            "{" => {
                out.push_str(if out.ends_with(' ') || out.ends_with('\n') || out.is_empty() { "{" } else { " {" });
                depth += 1;
                newline(&mut out, depth);
            }
            "}" => {
                depth = depth.saturating_sub(1);
                newline(&mut out, depth);
                out.push('}');
            }
            "(" => {
                parens += 1;
                out.push('(');
            }
            ")" => {
                parens = parens.saturating_sub(1);
                while out.ends_with(", ") {
                    out.truncate(out.len() - 2);
                }
                out.push(')');
            }
            ":" => out.push_str(": "),
            "!" | "]" => out.push_str(token),
            "[" => out.push('['),
            "=" => out.push_str(" = "),
            _ => {
                let joins = matches!(previous, Some(p) if p != "{" && p != "(" && p != ":" && p != "[" && p != "@" && p != "=");
                if parens > 0 {
                    if joins && !out.ends_with(' ') {
                        out.push_str(", ");
                    }
                } else if depth > 0 && joins && previous != Some("on") && !token.starts_with('@') {
                    if matches!(previous, Some("...")) {
                        out.push(' ');
                    } else {
                        newline(&mut out, depth);
                    }
                } else if !out.is_empty() && !out.ends_with(' ') && !out.ends_with('\n') && previous != Some("@") {
                    out.push(' ');
                }
                out.push_str(token);
            }
        }
        previous = Some(token);
    }
    out.trim().to_string()
}

/// A file's text as it is on disk, with git conflict marker lines marked.
pub fn raw_file(theme: &Theme, text: &str) -> gpui::Div {
    div()
        .mt_2()
        .p_2()
        .rounded_md()
        .bg(theme.input_background)
        .border_1()
        .border_color(theme.border)
        .font_family(theme.font_mono.clone())
        .text_xs()
        .children(text.lines().map(|line| {
            let marker = line.starts_with("<<<<<<<") || line.starts_with("=======") || line.starts_with(">>>>>>>");
            div()
                .when(marker, |this| this.text_color(theme.warning))
                .child(if line.is_empty() { " ".to_string() } else { line.to_string() })
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens<'a>(text: &'a str, spans: &Spans) -> Vec<(&'a str, Token)> {
        spans.iter().map(|(range, token)| (&text[range.clone()], *token)).collect()
    }

    #[test]
    fn json_tokens() {
        let text = r#"{"a": "b", "n": -1.5e3, "t": true, "v": "{{ x }}"}"#;
        let got = tokens(text, &spans(Language::Json, text, Some(&|name: &str| name == "x")));
        assert!(got.contains(&("\"a\"", Token::Key)));
        assert!(got.contains(&("\"b\"", Token::String)));
        assert!(got.contains(&("-1.5e3", Token::Number)));
        assert!(got.contains(&("true", Token::Keyword)));
        assert!(got.contains(&("{{ x }}", Token::Variable)));
        assert!(got.contains(&("\"", Token::String)), "the string around the variable keeps its color: {got:?}");
        let unknown = spans(Language::Plain, "{{ y }}", Some(&|_: &str| false));
        assert_eq!(unknown, [(0..7, Token::VariableError)]);
        for window in spans(Language::Json, text, None).windows(2) {
            assert!(window[0].0.end <= window[1].0.start, "{window:?}");
        }
    }

    #[test]
    fn xml_and_graphql_tokens() {
        let text = r#"<a href="x">hi</a><!-- c -->"#;
        let got = tokens(text, &spans(Language::Xml, text, None));
        assert!(got.contains(&("a", Token::Key)));
        assert!(got.contains(&("href", Token::Keyword)));
        assert!(got.contains(&("\"x\"", Token::String)));
        assert!(got.contains(&("<!-- c -->", Token::Comment)));
        let text = "query Me($id: ID!) { user(id: $id) { name } } # hi";
        let got = tokens(text, &spans(Language::GraphQl, text, None));
        assert!(got.contains(&("query", Token::Keyword)));
        assert!(got.contains(&("$id", Token::Number)));
        assert!(got.contains(&("# hi", Token::Comment)));
    }

    #[test]
    fn handles_non_ascii_text() {
        // Every byte offset is visited; none may slice inside a character.
        let text = "<p title=\"é\">Paralysis — ünïcode ✓ {{ naïve }}</p><!-- ç --> \"ß\": 1 # ü\n日本 query { ñ }";
        for language in [Language::Plain, Language::Json, Language::Xml, Language::GraphQl] {
            for (range, _) in spans(language, text, None) {
                assert!(text.is_char_boundary(range.start) && text.is_char_boundary(range.end), "{language:?} {range:?}");
            }
        }
        format_xml(text).ok();
        format_graphql(text);
    }

    #[test]
    fn formats_xml() {
        assert_eq!(
            format_xml("<?xml version=\"1.0\"?><a><b x=\"1\">text</b><c/><d></d></a>").unwrap(),
            "<?xml version=\"1.0\"?>\n<a>\n  <b x=\"1\">text</b>\n  <c/>\n  <d></d>\n</a>"
        );
        assert!(format_xml("<a").is_err());
        assert_eq!(
            format_xml("<!DOCTYPE html><html><head><meta charset=utf-8><title>T</title></head><body><br><p>x</p></body></html>").unwrap(),
            "<!DOCTYPE html>\n<html>\n  <head>\n    <meta charset=utf-8>\n    <title>T</title>\n  </head>\n  <body>\n    <br>\n    <p>x</p>\n  </body>\n</html>"
        );
    }

    #[test]
    fn formats_graphql() {
        assert_eq!(
            format_graphql("query Me($id: ID!) { user(id: $id, x: 1) { name email friends { name } } }"),
            "query Me($id: ID!) {\n  user(id: $id, x: 1) {\n    name\n    email\n    friends {\n      name\n    }\n  }\n}"
        );
        assert_eq!(format_graphql("{ me { ...F } }"), "{\n  me {\n    ...F\n  }\n}");
    }
}
