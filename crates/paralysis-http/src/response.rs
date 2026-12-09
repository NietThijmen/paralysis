use std::net::SocketAddr;
use std::time::Duration;

use crate::Headers;

/// The final response, with the redirects that led to it.
#[derive(Clone, Debug)]
pub struct HttpResponse {
    pub status: u16,
    /// Canonical reason phrase for the status, if it has one.
    pub reason: Option<&'static str>,
    /// `HTTP/1.1`, `HTTP/2.0`, ...
    pub version: String,
    /// URL of the final hop.
    pub url: String,
    /// Method of the final hop (a 303 turns a POST into a GET).
    pub method: String,
    pub headers: Headers,
    pub body: Vec<u8>,
    pub remote_addr: Option<SocketAddr>,
    /// Earlier hops, in order. Empty when there was no redirect.
    pub redirects: Vec<RedirectHop>,
    pub timing: Timing,
}

impl HttpResponse {
    /// First header with this name, compared case-insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// The body as text, with invalid UTF-8 replaced.
    pub fn text(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(&self.body)
    }

    pub fn size(&self) -> u64 {
        self.body.len() as u64
    }
}

/// One redirect response that was followed.
#[derive(Clone, Debug)]
pub struct RedirectHop {
    pub method: String,
    pub url: String,
    pub status: u16,
    pub headers: Headers,
}

/// When things happened, measured from the moment the request started.
///
/// reqwest does not expose DNS, connect or TLS phases; those need a custom connector.
#[derive(Clone, Copy, Debug, Default)]
pub struct Timing {
    /// Until the final response's headers arrived (time to first byte).
    pub headers: Duration,
    /// Until the whole body was read.
    pub total: Duration,
}

impl Timing {
    /// Time spent reading the body after the headers.
    pub fn download(&self) -> Duration {
        self.total.saturating_sub(self.headers)
    }
}
