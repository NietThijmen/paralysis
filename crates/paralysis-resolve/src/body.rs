//! Turning a request body into bytes and a content type.

use std::fs;
use std::path::Path;

use paralysis_http::Body;
use paralysis_vars::Scope;
use paralysis_workspace::{BodyKind, RequestBody};

use crate::PrepareError;

/// Encode `body`, resolving variables in it. Files are read relative to `project_dir`.
pub(crate) fn encode(body: &RequestBody, scope: &Scope, project_dir: &Path) -> Result<Body, PrepareError> {
    let render = |field: &str, text: &str| scope.render(text).map_err(|error| PrepareError::var(field, error));
    Ok(match body.kind {
        BodyKind::None => Body::None,
        BodyKind::Json | BodyKind::Text | BodyKind::Xml => {
            let content_type = body.kind.content_type().expect("text kinds have a content type");
            Body::with_type(content_type, render("body", &body.content)?.into_bytes())
        }
        BodyKind::Form => {
            let mut pairs = Vec::new();
            for pair in body.content.split(['\n', '&']).map(str::trim).filter(|pair| !pair.is_empty()) {
                let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
                pairs.push((render("body", name.trim())?, render("body", value.trim())?));
            }
            Body::with_type("application/x-www-form-urlencoded", encode_form(&pairs).into_bytes())
        }
        BodyKind::GraphQl => {
            let mut payload = serde_json::Map::new();
            payload.insert("query".into(), render("body.query", &body.content)?.into());
            let variables = render("body.variables", &body.variables)?;
            if !variables.trim().is_empty() {
                let parsed: serde_json::Value = serde_json::from_str(&variables)
                    .map_err(|err| PrepareError::Invalid(format!("GraphQL variables are not valid JSON: {err}")))?;
                payload.insert("variables".into(), parsed);
            }
            Body::with_type("application/json", serde_json::Value::Object(payload).to_string().into_bytes())
        }
        BodyKind::File => {
            let path = render("body.path", body.file.trim())?;
            if path.is_empty() {
                return Err(PrepareError::Invalid("The body is a file, but no path is set".into()));
            }
            let full = project_dir.join(&path);
            let data = fs::read(&full).map_err(|err| PrepareError::Invalid(format!("Cannot read {path}: {err}")))?;
            let content_type = match body.content_type.trim() {
                "" => guess_type(&path).to_string(),
                given => render("body.content_type", given)?,
            };
            Body::with_type(content_type, data)
        }
        BodyKind::Multipart => {
            let boundary = format!("paralysis-{:016x}", fastrand::u64(..));
            let mut data = Vec::new();
            for part in body.parts.iter().filter(|part| part.enabled && !part.name.trim().is_empty()) {
                let name = render("body.parts", part.name.trim())?;
                let value = render("body.parts", &part.value)?;
                data.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
                if part.file {
                    let full = project_dir.join(&value);
                    let bytes =
                        fs::read(&full).map_err(|err| PrepareError::Invalid(format!("Cannot read {value}: {err}")))?;
                    let file_name = Path::new(&value).file_name().map_or(value.clone(), |n| n.to_string_lossy().into_owned());
                    let content_type =
                        if part.content_type.is_empty() { guess_type(&value).to_string() } else { part.content_type.clone() };
                    data.extend_from_slice(
                        format!(
                            "Content-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: {content_type}\r\n\r\n",
                            quote(&name),
                            quote(&file_name)
                        )
                        .as_bytes(),
                    );
                    data.extend_from_slice(&bytes);
                } else {
                    data.extend_from_slice(format!("Content-Disposition: form-data; name=\"{}\"\r\n", quote(&name)).as_bytes());
                    if !part.content_type.is_empty() {
                        data.extend_from_slice(format!("Content-Type: {}\r\n", part.content_type).as_bytes());
                    }
                    data.extend_from_slice(b"\r\n");
                    data.extend_from_slice(value.as_bytes());
                }
                data.extend_from_slice(b"\r\n");
            }
            data.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
            Body::with_type(format!("multipart/form-data; boundary={boundary}"), data)
        }
    })
}

/// Escape a name for a quoted `Content-Disposition` parameter.
fn quote(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "%22").replace(['\r', '\n'], " ")
}

/// `a=1&b=2`, percent-encoding each part.
pub(crate) fn encode_form(pairs: &[(String, String)]) -> String {
    pairs.iter().map(|(name, value)| format!("{}={}", form_escape(name), form_escape(value))).collect::<Vec<_>>().join("&")
}

fn form_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => out.push(byte as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// A content type from a file extension.
pub fn guess_type(path: &str) -> &'static str {
    let ext = Path::new(path).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "json" => "application/json",
        "xml" => "application/xml",
        "txt" | "md" => "text/plain; charset=utf-8",
        "csv" => "text/csv",
        "html" | "htm" => "text/html; charset=utf-8",
        "js" => "text/javascript",
        "css" => "text/css",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "yaml" | "yml" => "application/yaml",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use paralysis_workspace::FormPart;

    use super::*;

    fn bytes(body: Body) -> (String, String) {
        let Body::Bytes { content_type, data } = body else { panic!("no body") };
        (content_type.unwrap(), String::from_utf8(data).unwrap())
    }

    #[test]
    fn form_encodes_after_resolving() {
        let scope = Scope::new().with_os_env(|_| Some("a&b".into()));
        let body = RequestBody::text(BodyKind::Form, "name=Test User\nq={{ env.X }}&b=c=d");
        let (content_type, text) = bytes(encode(&body, &scope, Path::new(".")).unwrap());
        assert_eq!(content_type, "application/x-www-form-urlencoded");
        assert_eq!(text, "name=Test+User&q=a%26b&b=c%3Dd");
    }

    #[test]
    fn graphql_wraps_query_and_variables() {
        let body = RequestBody { kind: BodyKind::GraphQl, content: "{ me }".into(), variables: "{\"a\": 1}".into(), ..Default::default() };
        let (_, text) = bytes(encode(&body, &Scope::new(), Path::new(".")).unwrap());
        assert_eq!(text, r#"{"query":"{ me }","variables":{"a":1}}"#);
        let bad = RequestBody { variables: "{".into(), ..body };
        assert!(encode(&bad, &Scope::new(), Path::new(".")).is_err());
    }

    #[test]
    fn files_and_multipart() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("pic.png"), [0x89, b'P', b'N', b'G']).unwrap();
        let file = RequestBody { kind: BodyKind::File, file: "pic.png".into(), ..Default::default() };
        let Body::Bytes { content_type, data } = encode(&file, &Scope::new(), temp.path()).unwrap() else { panic!() };
        assert_eq!((content_type.as_deref(), data.len()), (Some("image/png"), 4));
        assert!(encode(&RequestBody { file: "missing".into(), ..file }, &Scope::new(), temp.path()).is_err());

        fs::write(temp.path().join("a.txt"), "hello").unwrap();
        let multipart = RequestBody {
            kind: BodyKind::Multipart,
            parts: vec![FormPart::text("name", "x"), FormPart::file("doc", "a.txt"), FormPart { enabled: false, ..FormPart::text("off", "1") }],
            ..Default::default()
        };
        let (content_type, text) = bytes(encode(&multipart, &Scope::new(), temp.path()).unwrap());
        let boundary = content_type.strip_prefix("multipart/form-data; boundary=").unwrap();
        assert!(text.starts_with(&format!("--{boundary}\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\nx\r\n")), "{text}");
        assert!(text.contains("name=\"doc\"; filename=\"a.txt\"\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nhello\r\n"), "{text}");
        assert!(!text.contains("off"));
        assert!(text.ends_with(&format!("--{boundary}--\r\n")));
    }
}
