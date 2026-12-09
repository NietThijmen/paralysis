//! A finished request/response pair, with the body already split into display lines.
//!
//! Preparing the body (pretty-printing JSON, splitting lines, building the hex dump)
//! can take a while for large responses, so it runs on the network thread together
//! with the request, and the UI only ever renders the lines it can see.

use std::sync::Arc;
use std::time::SystemTime;

use gpui::{Image, ImageFormat, SharedString};
use paralysis_history::{Entry, Outcome};
use paralysis_http::{HttpRequest, HttpResponse};

use crate::code::{self, Language};
use crate::response_view::ResponseState;

/// Lines longer than this are broken up for display, so a minified megabyte of JSON
/// does not become one unrenderable line.
const MAX_LINE_CHARS: usize = 400;
/// The hex view covers at most this many bytes.
const MAX_HEX_BYTES: usize = 1 << 20;

pub struct Exchange {
    pub request: HttpRequest,
    pub response: HttpResponse,
    pub body: PreparedBody,
    pub cookies: Vec<Cookie>,
    pub sent_at: SystemTime,
    /// The body came from history, where it was stored cut short.
    pub body_truncated: bool,
}

/// Turn a send (fresh or from history) into what the response view shows, preparing
/// the body. Slow for large bodies: call it off the UI thread.
pub fn prepare(entry: Entry) -> ResponseState {
    match entry.outcome {
        Outcome::Response { response, body_truncated } => {
            let mut exchange = Exchange::new(entry.request, response, entry.sent_at);
            exchange.body_truncated = body_truncated;
            ResponseState::Received(Arc::new(exchange))
        }
        Outcome::Failed { message, elapsed } => ResponseState::Failed { message: message.into(), elapsed },
    }
}

impl Exchange {
    pub fn new(request: HttpRequest, response: HttpResponse, sent_at: SystemTime) -> Self {
        let content_type = response.header("content-type").map(str::to_string);
        let body = PreparedBody::new(&response.body, content_type.as_deref());
        let cookies = response
            .headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
            .map(|(_, value)| Cookie::parse(value))
            .collect();
        Self { request, response, body, cookies, sent_at, body_truncated: false }
    }

    /// The URL the first hop went to, query included.
    pub fn sent_url(&self) -> &str {
        self.response.redirects.first().map_or(&self.response.url, |hop| &hop.url)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyFormat {
    Empty,
    Json,
    /// XML or HTML.
    Markup,
    Text,
    Image,
    Binary,
}

pub type Lines = Arc<Vec<SharedString>>;

pub struct PreparedBody {
    pub format: BodyFormat,
    /// Colors for the lines of `pretty` and `raw`.
    pub language: Language,
    /// Pretty-printed lines, for JSON and markup.
    pub pretty: Option<Lines>,
    /// The body as text, for anything that is valid UTF-8.
    pub raw: Option<Lines>,
    pub hex: Lines,
    /// True when the hex view stops before the end of the body.
    pub hex_truncated: bool,
    /// The parsed document, for the JSON filter.
    pub json: Option<Arc<serde_json::Value>>,
    /// The picture, for image responses.
    pub image: Option<Arc<Image>>,
}

/// The image format of a content type GPUI can draw.
fn image_format(content_type: &str) -> Option<ImageFormat> {
    let mime = content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    Some(match mime.as_str() {
        "image/png" => ImageFormat::Png,
        "image/jpeg" | "image/jpg" => ImageFormat::Jpeg,
        "image/gif" => ImageFormat::Gif,
        "image/webp" => ImageFormat::Webp,
        "image/svg+xml" => ImageFormat::Svg,
        "image/bmp" => ImageFormat::Bmp,
        "image/tiff" => ImageFormat::Tiff,
        _ => return None,
    })
}

impl PreparedBody {
    pub fn new(body: &[u8], content_type: Option<&str>) -> Self {
        let hex_truncated = body.len() > MAX_HEX_BYTES;
        let hex = Arc::new(hex_lines(&body[..body.len().min(MAX_HEX_BYTES)]));
        let mut prepared = Self {
            format: BodyFormat::Empty,
            language: Language::Plain,
            pretty: None,
            raw: None,
            hex,
            hex_truncated,
            json: None,
            image: None,
        };
        if body.is_empty() {
            return prepared;
        }
        if let Some(format) = content_type.and_then(image_format) {
            prepared.format = BodyFormat::Image;
            prepared.image = Some(Arc::new(Image::from_bytes(format, body.to_vec())));
            // An SVG is text too.
            prepared.raw = std::str::from_utf8(body).ok().map(|text| Arc::new(display_lines(text)));
            prepared.language = Language::Xml;
            return prepared;
        }
        let Ok(text) = std::str::from_utf8(body) else {
            prepared.format = BodyFormat::Binary;
            return prepared;
        };
        prepared.raw = Some(Arc::new(display_lines(text)));
        prepared.format = BodyFormat::Text;

        let content_type = content_type.unwrap_or_default().to_ascii_lowercase();
        let first = text.trim_start().as_bytes().first().copied();
        let looks_json = content_type.contains("json") || matches!(first, Some(b'{' | b'['));
        if looks_json {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
                if let Ok(pretty) = serde_json::to_string_pretty(&value) {
                    prepared.pretty = Some(Arc::new(display_lines(&pretty)));
                }
                prepared.json = Some(Arc::new(value));
                prepared.format = BodyFormat::Json;
                prepared.language = Language::Json;
                return prepared;
            }
        }
        let looks_markup = content_type.contains("xml") || content_type.contains("html") || first == Some(b'<');
        if looks_markup {
            prepared.format = BodyFormat::Markup;
            prepared.language = Language::Xml;
            // HTML is often not well-formed XML; indenting it anyway is still useful.
            if let Ok(pretty) = code::format_xml(text) {
                prepared.pretty = Some(Arc::new(display_lines(&pretty)));
            }
        }
        prepared
    }
}

/// Lines for showing a filter result: a JSON value pretty-printed.
pub fn json_lines(value: &serde_json::Value) -> Lines {
    Arc::new(display_lines(&serde_json::to_string_pretty(value).unwrap_or_default()))
}

fn display_lines(text: &str) -> Vec<SharedString> {
    let mut lines = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.len() <= MAX_LINE_CHARS {
            lines.push(SharedString::from(line.replace('\t', "    ")));
            continue;
        }
        let mut chunk = String::with_capacity(MAX_LINE_CHARS);
        for (count, ch) in line.chars().enumerate() {
            if count > 0 && count % MAX_LINE_CHARS == 0 {
                lines.push(std::mem::take(&mut chunk).into());
            }
            chunk.push(if ch == '\t' { ' ' } else { ch });
        }
        lines.push(chunk.into());
    }
    if lines.len() > 1 && lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    lines
}

fn hex_lines(bytes: &[u8]) -> Vec<SharedString> {
    bytes
        .chunks(16)
        .enumerate()
        .map(|(row, chunk)| {
            let mut line = format!("{:08x}  ", row * 16);
            for ix in 0..16 {
                match chunk.get(ix) {
                    Some(byte) => line.push_str(&format!("{byte:02x} ")),
                    None => line.push_str("   "),
                }
                if ix == 7 {
                    line.push(' ');
                }
            }
            line.push(' ');
            line.extend(chunk.iter().map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '.' }));
            line.into()
        })
        .collect()
}

/// A `Set-Cookie` header, split up for display. Not a validating parser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub attributes: Vec<String>,
}

impl Cookie {
    pub fn parse(header: &str) -> Self {
        let mut parts = header.split(';').map(str::trim);
        let pair = parts.next().unwrap_or_default();
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        Self {
            name: name.trim().to_string(),
            value: value.trim().to_string(),
            attributes: parts.filter(|part| !part.is_empty()).map(str::to_string).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pretty_prints_json_and_keeps_key_order() {
        let body = PreparedBody::new(br#"{"b":1,"a":[true]}"#, Some("application/json"));
        assert_eq!(body.format, BodyFormat::Json);
        let pretty: Vec<_> = body.pretty.unwrap().iter().map(|l| l.to_string()).collect();
        assert_eq!(pretty, ["{", "  \"b\": 1,", "  \"a\": [", "    true", "  ]", "}"]);
        assert_eq!(body.raw.unwrap().len(), 1);
    }

    #[test]
    fn falls_back_to_text_and_binary() {
        let body = PreparedBody::new(b"{not json\nline 2\n", Some("application/json"));
        assert_eq!(body.format, BodyFormat::Text);
        assert_eq!(body.raw.unwrap().len(), 2);

        let body = PreparedBody::new(&[0xff, 0x00, b'A'], None);
        assert_eq!(body.format, BodyFormat::Binary);
        assert!(body.raw.is_none());
        assert!(body.hex[0].starts_with("00000000  ff 00 41"));
        assert!(body.hex[0].ends_with("..A"));

        assert_eq!(PreparedBody::new(b"", None).format, BodyFormat::Empty);
    }

    #[test]
    fn prepares_markup_and_images() {
        let body = PreparedBody::new(b"<a><b>1</b></a>", Some("application/xml"));
        assert_eq!(body.format, BodyFormat::Markup);
        assert_eq!(body.pretty.unwrap().len(), 3);
        let body = PreparedBody::new(b"<p>loose html", Some("text/html"));
        assert_eq!(body.format, BodyFormat::Markup);
        assert!(body.pretty.is_some());
        let body = PreparedBody::new(&[0x89, b'P', b'N', b'G'], Some("image/png"));
        assert_eq!(body.format, BodyFormat::Image);
        assert!(body.image.is_some());
        let body = PreparedBody::new(br#"{"a":[1,2]}"#, None);
        assert_eq!(body.json.as_deref(), Some(&serde_json::json!({ "a": [1, 2] })));
    }

    #[test]
    fn breaks_long_lines() {
        let long = "x".repeat(MAX_LINE_CHARS * 2 + 5);
        let lines = display_lines(&long);
        assert_eq!(lines.iter().map(|l| l.len()).collect::<Vec<_>>(), [MAX_LINE_CHARS, MAX_LINE_CHARS, 5]);
    }

    #[test]
    fn parses_set_cookie() {
        let cookie = Cookie::parse("flavor=oatmeal; Path=/; HttpOnly");
        assert_eq!(cookie.name, "flavor");
        assert_eq!(cookie.value, "oatmeal");
        assert_eq!(cookie.attributes, ["Path=/", "HttpOnly"]);
    }
}
