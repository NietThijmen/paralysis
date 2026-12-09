//! Bring requests in from other tools, and send them back out.
//!
//! - [`curl`]: parse a curl command into a request, export a request as curl.
//! - [`openapi`]: an OpenAPI 3.0/3.1 document into a folder of requests.
//! - [`insomnia`]: an Insomnia v4 export into folders, requests and environments.
//!
//! OpenAPI and Insomnia produce a [`Plan`], written by [`apply`], which merges with
//! what an earlier import of the same source wrote.

pub mod curl;
pub mod insomnia;
pub mod openapi;
mod plan;

pub use plan::{apply, merge, Plan, PlannedFolder, PlannedVariables, Report};

use std::path::Path;

use paralysis_http::{HttpClient, HttpRequest};

/// Read an import source: an `http(s)://` URL, or a file path (relative to `base`).
pub async fn read_source(client: &HttpClient, source: &str, base: &Path) -> Result<String, String> {
    if source.starts_with("http://") || source.starts_with("https://") {
        let mut request = HttpRequest::new("GET", source);
        request.headers.push(("Accept".into(), "application/json, application/yaml;q=0.9, */*;q=0.5".into()));
        let response = client.send(&request).await.map_err(|err| format!("cannot fetch {source}: {err}"))?;
        if !(200..300).contains(&response.status) {
            return Err(format!("cannot fetch {source}: HTTP {}", response.status));
        }
        return String::from_utf8(response.body).map_err(|_| format!("{source} is not text"));
    }
    let path = base.join(source);
    std::fs::read_to_string(&path).map_err(|err| format!("cannot read {}: {err}", path.display()))
}

/// How a source is recorded: a URL as is, a file relative to `project` when inside it.
pub fn source_label(source: &str, project: &Path) -> String {
    if source.contains("://") {
        return source.to_string();
    }
    let path = Path::new(source);
    let absolute = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir().map(|d| d.join(path)).unwrap_or_else(|_| path.to_path_buf()) };
    let absolute = absolute.canonicalize().unwrap_or(absolute);
    let project = project.canonicalize().unwrap_or_else(|_| project.to_path_buf());
    absolute.strip_prefix(&project).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| absolute.to_string_lossy().into_owned())
}

/// The kinds of document [`plan_for`] understands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    OpenApi,
    Insomnia,
}

impl Format {
    /// Guess from the text: an `openapi:`/`swagger:` key or an Insomnia export marker.
    pub fn detect(text: &str) -> Option<Format> {
        let head: String = text.chars().take(4096).collect();
        if head.contains("__export_format") {
            Some(Format::Insomnia)
        } else if head.contains("openapi") || head.contains("swagger") {
            Some(Format::OpenApi)
        } else {
            None
        }
    }

    /// The prefix of `source:` in `_folder.yaml`.
    pub fn as_str(self) -> &'static str {
        match self {
            Format::OpenApi => "openapi",
            Format::Insomnia => "insomnia",
        }
    }
}

/// Parse `text` as `format` (guessed when `None`) and plan its import into `into`
/// (defaulting to a folder named after the document). Returns the plan and folder.
pub fn plan_for(text: &str, format: Option<Format>, source: &str, into: Option<&str>) -> Result<(Plan, String), String> {
    let format = format.or_else(|| Format::detect(text)).ok_or("not an OpenAPI document or an Insomnia export")?;
    match format {
        Format::OpenApi => {
            let spec = openapi::parse(text)?;
            let folder = into.map(|i| i.trim_matches('/').to_string()).unwrap_or_else(|| openapi::default_folder(&spec));
            Ok((openapi::plan(&spec, source, &folder), folder))
        }
        Format::Insomnia => {
            let export = insomnia::parse(text)?;
            let folder = into.map(|i| i.trim_matches('/').to_string()).unwrap_or_else(|| insomnia::default_folder(&export));
            Ok((insomnia::plan(&export, source), folder))
        }
    }
}

/// The format and source of folder settings' `source:` (`openapi:specs/api.yaml`).
pub fn parse_source(recorded: &str) -> Option<(Format, &str)> {
    let (kind, source) = recorded.split_once(':')?;
    let format = match kind {
        "openapi" => Format::OpenApi,
        "insomnia" => Format::Insomnia,
        _ => return None,
    };
    Some((format, source))
}
