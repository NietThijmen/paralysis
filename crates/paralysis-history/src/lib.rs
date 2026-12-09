//! The history of sent requests: what was sent and what came back, kept per request in
//! `.paralysis/local/history/`.
//!
//! `local/` is git-ignored, so history stays on the developer's machine; it does hold
//! whatever the requests carried, tokens and passwords included.
//!
//! Every send is two files in the request's folder, named by when it was sent:
//!
//! ```text
//! local/history/auth/login/
//!     1765272524123.json    request, response headers, redirects, timing (or the error)
//!     1765272524123.body    the response body, as received
//! ```
//!
//! The JSON is small, so a request's list is read without touching the bodies. Only
//! the newest entries of a request are kept ([`LIMIT`] unless set with
//! [`History::with_limits`], from `history:` in `config.yaml`).

use std::fs;
use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use paralysis_http::{Body, HttpRequest, HttpResponse, RedirectHop, RequestOptions, Span, Timing};
use serde::{Deserialize, Serialize};

/// Entries kept per request by default; older ones are deleted when a new one is
/// recorded.
pub const LIMIT: usize = 50;
/// Response bodies are stored up to this size by default.
pub const MAX_BODY: usize = 10 << 20;

/// The history folder of one workspace.
#[derive(Clone, Debug)]
pub struct History {
    dir: PathBuf,
    keep: usize,
    max_body: usize,
}

/// One send, as stored.
#[derive(Clone, Debug)]
pub struct Entry {
    pub sent_at: SystemTime,
    /// The environment that was selected, if any.
    pub environment: Option<String>,
    /// The request as sent. Its options are not stored and load as defaults.
    pub request: HttpRequest,
    pub outcome: Outcome,
}

// One entry at a time is handled; boxing the response would buy nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug)]
pub enum Outcome {
    /// When loaded, the body is what was stored, cut at the history's body limit;
    /// [`Entry::body_truncated`] says so.
    Response { response: HttpResponse, body_truncated: bool },
    Failed { message: String, elapsed: Duration },
}

impl Entry {
    pub fn response(
        sent_at: SystemTime,
        environment: Option<String>,
        request: HttpRequest,
        response: HttpResponse,
    ) -> Self {
        Self { sent_at, environment, request, outcome: Outcome::Response { response, body_truncated: false } }
    }

    pub fn failed(
        sent_at: SystemTime,
        environment: Option<String>,
        request: HttpRequest,
        message: String,
        elapsed: Duration,
    ) -> Self {
        Self { sent_at, environment, request, outcome: Outcome::Failed { message, elapsed } }
    }

    pub fn body_truncated(&self) -> bool {
        matches!(self.outcome, Outcome::Response { body_truncated: true, .. })
    }
}

/// What a history list shows for an entry, read without its body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    /// Names the entry within its request's history.
    pub id: String,
    pub sent_at: SystemTime,
    pub environment: Option<String>,
    pub method: String,
    pub url: String,
    /// `None` when the request failed.
    pub status: Option<u16>,
    pub error: Option<String>,
    /// Total time, or until the failure.
    pub elapsed: Duration,
    /// Size of the response body as received.
    pub size: u64,
}

impl History {
    /// The history of the workspace in `workspace_dir`, a `.paralysis/` folder.
    pub fn new(workspace_dir: &Path) -> Self {
        Self { dir: workspace_dir.join("local").join("history"), keep: LIMIT, max_body: MAX_BODY }
    }

    /// Keep `keep` entries per request (at least one) and store bodies up to `max_body` bytes.
    pub fn with_limits(mut self, keep: usize, max_body: usize) -> Self {
        self.keep = keep.max(1);
        self.max_body = max_body;
        self
    }

    /// Entries kept per request.
    pub fn keep(&self) -> usize {
        self.keep
    }

    /// The largest body stored, in bytes.
    pub fn max_body(&self) -> usize {
        self.max_body
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Store `entry` as the newest entry of `request_id`, and forget entries beyond
    /// the limit.
    pub fn record(&self, request_id: &str, entry: &Entry) -> io::Result<Summary> {
        let dir = self.request_dir(request_id)?;
        fs::create_dir_all(&dir)?;

        let (id, mut claim) = claim_id(&dir, millis(entry.sent_at))?;
        let stored = Stored::from_entry(entry);
        if let Outcome::Response { response, .. } = &entry.outcome {
            if !response.body.is_empty() {
                let body = &response.body[..response.body.len().min(self.max_body)];
                fs::write(dir.join(format!("{id}.body")), body)?;
            }
        }
        let json = serde_json::to_vec_pretty(&stored).map_err(io::Error::other)?;
        claim.write_all(&json)?;
        claim.sync_data()?;
        drop(claim);

        self.prune(&dir)?;
        Ok(stored.summary(id))
    }

    /// The entries of `request_id`, newest first. Entries that cannot be read are left
    /// out.
    pub fn list(&self, request_id: &str) -> io::Result<Vec<Summary>> {
        let dir = self.request_dir(request_id)?;
        Ok(entry_ids(&dir)?
            .into_iter()
            .rev()
            .filter_map(|id| {
                let stored = read_stored(&dir, &id).ok()?;
                Some(stored.summary(id))
            })
            .collect())
    }

    /// The entry `id` of `request_id`, body included.
    pub fn load(&self, request_id: &str, id: &str) -> io::Result<Entry> {
        if !is_entry_id(id) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("not a history entry: {id}")));
        }
        let dir = self.request_dir(request_id)?;
        let stored = read_stored(&dir, id)?;
        let body = match fs::read(dir.join(format!("{id}.body"))) {
            Ok(body) => body,
            Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(err) => return Err(err),
        };
        stored.into_entry(body)
    }

    /// Forget every entry of `request_id`. The histories of requests in folders below
    /// it are kept.
    pub fn clear(&self, request_id: &str) -> io::Result<()> {
        let dir = self.request_dir(request_id)?;
        for id in entry_ids(&dir)? {
            remove_entry(&dir, &id)?;
        }
        Ok(())
    }

    fn request_dir(&self, request_id: &str) -> io::Result<PathBuf> {
        let mut dir = self.dir.clone();
        for part in request_id.split('/') {
            if part.is_empty() || part == "." || part == ".." || part.contains('\\') {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("not a request id: {request_id}")));
            }
            dir.push(part);
        }
        Ok(dir)
    }

    fn prune(&self, dir: &Path) -> io::Result<()> {
        let ids = entry_ids(dir)?;
        for id in &ids[..ids.len().saturating_sub(self.keep)] {
            remove_entry(dir, id)?;
        }
        Ok(())
    }
}

/// Create `<stamp>.json`, or `<stamp>-1.json` and so on if two sends share a
/// millisecond. Names sort in the order they were sent.
fn claim_id(dir: &Path, stamp: u64) -> io::Result<(String, fs::File)> {
    for n in 0..1000 {
        let id = if n == 0 { format!("{stamp:013}") } else { format!("{stamp:013}-{n:03}") };
        match fs::OpenOptions::new().write(true).create_new(true).open(dir.join(format!("{id}.json"))) {
            Ok(file) => return Ok((id, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "too many history entries in one millisecond"))
}

/// Entry ids in `dir`, oldest first.
fn entry_ids(dir: &Path) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    let mut ids: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|entry| entry.file_name().to_str()?.strip_suffix(".json").map(str::to_string))
        .filter(|id| is_entry_id(id))
        .collect();
    ids.sort();
    Ok(ids)
}

fn is_entry_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit() || b == b'-')
}

fn remove_entry(dir: &Path, id: &str) -> io::Result<()> {
    for ext in ["json", "body"] {
        match fs::remove_file(dir.join(format!("{id}.{ext}"))) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
    }
    Ok(())
}

fn read_stored(dir: &Path, id: &str) -> io::Result<Stored> {
    let text = fs::read(dir.join(format!("{id}.json")))?;
    serde_json::from_slice(&text).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

fn millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

// The file format. Durations are whole microseconds.

#[derive(Serialize, Deserialize)]
struct Stored {
    sent_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    environment: Option<String>,
    request: StoredRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    response: Option<StoredResponse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<StoredError>,
}

#[derive(Serialize, Deserialize)]
struct StoredRequest {
    method: String,
    url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    query: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    headers: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    body: Option<StoredBody>,
}

#[derive(Serialize, Deserialize)]
struct StoredBody {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    content_type: Option<String>,
    /// UTF-8 bodies are kept as text, anything else as base64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base64: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct StoredResponse {
    status: u16,
    version: String,
    method: String,
    url: String,
    #[serde(default)]
    headers: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote_addr: Option<SocketAddr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    resolved: Vec<IpAddr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    redirects: Vec<StoredHop>,
    timing: StoredTiming,
    body_size: u64,
}

#[derive(Serialize, Deserialize)]
struct StoredHop {
    status: u16,
    method: String,
    url: String,
    #[serde(default)]
    headers: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote_addr: Option<SocketAddr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    resolved: Vec<IpAddr>,
    timing: StoredTiming,
}

#[derive(Serialize, Deserialize)]
struct StoredError {
    message: String,
    elapsed: u64,
}

#[derive(Serialize, Deserialize)]
struct StoredTiming {
    #[serde(default)]
    start: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dns: Option<[u64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    connect: Option<[u64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tls: Option<[u64; 2]>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    reused_connection: bool,
    headers: u64,
    total: u64,
}

fn micros(duration: Duration) -> u64 {
    duration.as_micros().try_into().unwrap_or(u64::MAX)
}

impl From<Timing> for StoredTiming {
    fn from(t: Timing) -> Self {
        let span = |span: Option<Span>| span.map(|s| [micros(s.start), micros(s.end)]);
        Self {
            start: micros(t.start),
            dns: span(t.dns),
            connect: span(t.connect),
            tls: span(t.tls),
            reused_connection: t.reused_connection,
            headers: micros(t.headers),
            total: micros(t.total),
        }
    }
}

impl From<&StoredTiming> for Timing {
    fn from(t: &StoredTiming) -> Self {
        let span = |span: Option<[u64; 2]>| {
            span.map(|[start, end]| Span { start: Duration::from_micros(start), end: Duration::from_micros(end) })
        };
        Self {
            start: Duration::from_micros(t.start),
            dns: span(t.dns),
            connect: span(t.connect),
            tls: span(t.tls),
            reused_connection: t.reused_connection,
            headers: Duration::from_micros(t.headers),
            total: Duration::from_micros(t.total),
        }
    }
}

impl Stored {
    fn from_entry(entry: &Entry) -> Self {
        let request = &entry.request;
        let body = match &request.body {
            Body::None => None,
            Body::Bytes { content_type, data } => Some(match String::from_utf8(data.clone()) {
                Ok(text) => StoredBody { content_type: content_type.clone(), text: Some(text), base64: None },
                Err(_) => StoredBody {
                    content_type: content_type.clone(),
                    text: None,
                    base64: Some(base64::engine::general_purpose::STANDARD.encode(data)),
                },
            }),
        };
        let (response, error) = match &entry.outcome {
            Outcome::Response { response: r, .. } => (
                Some(StoredResponse {
                    status: r.status,
                    version: r.version.clone(),
                    method: r.method.clone(),
                    url: r.url.clone(),
                    headers: r.headers.clone(),
                    remote_addr: r.remote_addr,
                    resolved: r.resolved.clone(),
                    redirects: r
                        .redirects
                        .iter()
                        .map(|hop| StoredHop {
                            status: hop.status,
                            method: hop.method.clone(),
                            url: hop.url.clone(),
                            headers: hop.headers.clone(),
                            remote_addr: hop.remote_addr,
                            resolved: hop.resolved.clone(),
                            timing: hop.timing.into(),
                        })
                        .collect(),
                    timing: r.timing.into(),
                    body_size: r.size(),
                }),
                None,
            ),
            Outcome::Failed { message, elapsed } => {
                (None, Some(StoredError { message: message.clone(), elapsed: micros(*elapsed) }))
            }
        };
        Stored {
            sent_at: millis(entry.sent_at),
            environment: entry.environment.clone(),
            request: StoredRequest {
                method: request.method.clone(),
                url: request.url.clone(),
                query: request.query.clone(),
                headers: request.headers.clone(),
                body,
            },
            response,
            error,
        }
    }

    fn summary(&self, id: String) -> Summary {
        let response = self.response.as_ref();
        Summary {
            id,
            sent_at: UNIX_EPOCH + Duration::from_millis(self.sent_at),
            environment: self.environment.clone(),
            method: self.request.method.clone(),
            url: self.request.url.clone(),
            status: response.map(|r| r.status),
            error: self.error.as_ref().map(|e| e.message.clone()),
            elapsed: Duration::from_micros(match (response, &self.error) {
                (Some(r), _) => r.timing.total,
                (None, Some(e)) => e.elapsed,
                (None, None) => 0,
            }),
            size: response.map_or(0, |r| r.body_size),
        }
    }

    fn into_entry(self, body: Vec<u8>) -> io::Result<Entry> {
        let invalid = |message: String| io::Error::new(io::ErrorKind::InvalidData, message);
        let request_body = match self.request.body {
            None => Body::None,
            Some(StoredBody { content_type, text: Some(text), .. }) => {
                Body::Bytes { content_type, data: text.into_bytes() }
            }
            Some(StoredBody { content_type, base64: Some(encoded), .. }) => Body::Bytes {
                content_type,
                data: base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .map_err(|err| invalid(format!("request body: {err}")))?,
            },
            Some(StoredBody { content_type, .. }) => Body::Bytes { content_type, data: Vec::new() },
        };
        let request = HttpRequest {
            method: self.request.method,
            url: self.request.url,
            query: self.request.query,
            headers: self.request.headers,
            body: request_body,
            options: RequestOptions::default(),
        };
        let outcome = match (self.response, self.error) {
            (Some(r), _) => Outcome::Response {
                body_truncated: (body.len() as u64) < r.body_size,
                response: HttpResponse {
                    status: r.status,
                    reason: paralysis_http::canonical_reason(r.status),
                    version: r.version,
                    url: r.url,
                    method: r.method,
                    headers: r.headers,
                    body,
                    remote_addr: r.remote_addr,
                    resolved: r.resolved,
                    redirects: r
                        .redirects
                        .into_iter()
                        .map(|hop| RedirectHop {
                            timing: (&hop.timing).into(),
                            method: hop.method,
                            url: hop.url,
                            status: hop.status,
                            headers: hop.headers,
                            remote_addr: hop.remote_addr,
                            resolved: hop.resolved,
                        })
                        .collect(),
                    timing: (&r.timing).into(),
                },
            },
            (None, Some(e)) => Outcome::Failed { message: e.message, elapsed: Duration::from_micros(e.elapsed) },
            (None, None) => return Err(invalid("entry has neither a response nor an error".into())),
        };
        Ok(Entry {
            sent_at: UNIX_EPOCH + Duration::from_millis(self.sent_at),
            environment: self.environment,
            request,
            outcome,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(status: u16, body: &[u8]) -> HttpResponse {
        let span = |a: u64, b: u64| Some(Span { start: Duration::from_micros(a), end: Duration::from_micros(b) });
        HttpResponse {
            status,
            reason: None,
            version: "HTTP/1.1".into(),
            url: "https://example.com/new".into(),
            method: "GET".into(),
            headers: vec![("content-type".into(), "text/plain".into())],
            body: body.to_vec(),
            remote_addr: Some("93.184.216.34:443".parse().unwrap()),
            resolved: vec!["93.184.216.34".parse().unwrap(), "::1".parse().unwrap()],
            redirects: vec![RedirectHop {
                method: "POST".into(),
                url: "https://example.com/old".into(),
                status: 303,
                headers: vec![("location".into(), "/new".into())],
                remote_addr: None,
                resolved: Vec::new(),
                timing: Timing {
                    dns: span(1, 20),
                    connect: span(20, 50),
                    tls: span(50, 90),
                    headers: Duration::from_micros(120),
                    total: Duration::from_micros(120),
                    ..Default::default()
                },
            }],
            timing: Timing {
                start: Duration::from_micros(121),
                reused_connection: true,
                headers: Duration::from_micros(200),
                total: Duration::from_micros(250),
                ..Default::default()
            },
        }
    }

    fn at(ms: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_millis(ms)
    }

    #[test]
    fn records_and_loads_a_response() {
        let temp = tempfile::tempdir().unwrap();
        let history = History::new(temp.path());
        let request = HttpRequest::new("POST", "https://example.com/old")
            .query("q", "1")
            .header("Authorization", "Bearer x")
            .body(Body::with_type("application/octet-stream", vec![0xff, 0x00]));
        let entry = Entry::response(at(1_700_000_000_000), Some("local".into()), request, response(200, b"hello"));

        let summary = history.record("auth/login", &entry).unwrap();
        assert_eq!(summary.id, "1700000000000");
        assert_eq!((summary.status, summary.size), (Some(200), 5));
        assert_eq!(summary.elapsed, Duration::from_micros(250));
        assert!(temp.path().join("local/history/auth/login/1700000000000.body").is_file());
        assert_eq!(history.list("auth/login").unwrap(), std::slice::from_ref(&summary));

        let loaded = history.load("auth/login", &summary.id).unwrap();
        assert!(!loaded.body_truncated());
        assert_eq!(loaded.sent_at, entry.sent_at);
        assert_eq!(loaded.environment.as_deref(), Some("local"));
        let Body::Bytes { data, .. } = &loaded.request.body else { panic!() };
        assert_eq!(data, &[0xff, 0x00]);
        assert_eq!(loaded.request.query, [("q".to_string(), "1".to_string())]);
        let Outcome::Response { response: got, .. } = loaded.outcome else { panic!() };
        let want = response(200, b"hello");
        assert_eq!(got.reason, Some("OK"));
        assert_eq!(got.body, want.body);
        assert_eq!(got.timing, want.timing);
        assert_eq!(got.resolved, want.resolved);
        assert_eq!(got.redirects[0].timing, want.redirects[0].timing);
        assert_eq!(got.redirects[0].headers, want.redirects[0].headers);
    }

    #[test]
    fn records_failures_and_lists_newest_first() {
        let temp = tempfile::tempdir().unwrap();
        let history = History::new(temp.path());
        let request = HttpRequest::new("GET", "https://nowhere.invalid/");
        let failed = Entry::failed(at(5), None, request.clone(), "dns error".into(), Duration::from_millis(3));
        history.record("health", &failed).unwrap();
        history.record("health", &failed).unwrap(); // same millisecond
        history.record("health", &Entry::response(at(9), None, request, response(500, b""))).unwrap();
        // A request in a folder named like this one keeps its own history.
        history.record("health/deep", &failed).unwrap();

        let list = history.list("health").unwrap();
        let ids: Vec<_> = list.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["0000000000009", "0000000000005-001", "0000000000005"]);
        assert_eq!(list[0].status, Some(500));
        assert_eq!(list[1].error.as_deref(), Some("dns error"));
        assert_eq!(list[1].elapsed, Duration::from_millis(3));
        assert!(matches!(history.load("health", &list[1].id).unwrap().outcome, Outcome::Failed { .. }));

        history.clear("health").unwrap();
        assert!(history.list("health").unwrap().is_empty());
        assert_eq!(history.list("health/deep").unwrap().len(), 1);
        assert!(history.list("never-sent").unwrap().is_empty());
    }

    #[test]
    fn keeps_the_newest_entries() {
        let temp = tempfile::tempdir().unwrap();
        let history = History::new(temp.path());
        let request = HttpRequest::new("GET", "http://x/");
        for ms in 0..(LIMIT as u64 + 3) {
            history.record("r", &Entry::response(at(ms), None, request.clone(), response(200, b"b"))).unwrap();
        }
        let list = history.list("r").unwrap();
        assert_eq!(list.len(), LIMIT);
        assert_eq!(list.last().unwrap().id, "0000000000003");
        assert!(!temp.path().join("local/history/r/0000000000002.body").exists());
    }

    #[test]
    fn refuses_paths_outside_the_history() {
        let temp = tempfile::tempdir().unwrap();
        let history = History::new(temp.path());
        assert!(history.list("../escape").is_err());
        assert!(history.load("ok", "../../x").is_err());
    }
}
