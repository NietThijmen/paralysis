use std::net::{IpAddr, SocketAddr};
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
    /// What the final hop's DNS lookup returned. Empty when there was no lookup: the
    /// host was an IP address or the connection was reused.
    pub resolved: Vec<IpAddr>,
    /// Earlier hops, in order. Empty when there was no redirect.
    pub redirects: Vec<RedirectHop>,
    /// The final hop's timing; `total` covers the whole exchange.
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
    pub remote_addr: Option<SocketAddr>,
    pub resolved: Vec<IpAddr>,
    /// The hop's timing. Its body is not read, so `total` equals `headers`.
    pub timing: Timing,
}

/// When things happened during one hop, measured from the moment the request (its
/// first hop) started, so the hops of a redirect chain line up on one time axis.
///
/// The connection phases are `None` when the hop did not go through them: no DNS for
/// an IP address, no TLS for http, and none of the three on a reused connection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timing {
    /// When this hop's request began. Zero for the first hop.
    pub start: Duration,
    pub dns: Option<Span>,
    /// The TCP connect.
    pub connect: Option<Span>,
    pub tls: Option<Span>,
    /// The hop went over a connection kept open from an earlier request.
    pub reused_connection: bool,
    /// The response headers arrived (time to first byte).
    pub headers: Duration,
    /// The whole body was read.
    pub total: Duration,
}

impl Timing {
    /// When the connection was ready to send on.
    pub fn connected(&self) -> Duration {
        [self.tls, self.connect, self.dns].into_iter().flatten().next().map_or(self.start, |span| span.end)
    }

    /// From the connection being ready to the first byte of the response: sending the
    /// request and the server working on it.
    pub fn waiting(&self) -> Duration {
        self.headers.saturating_sub(self.connected())
    }

    /// Time spent reading the body after the headers.
    pub fn download(&self) -> Duration {
        self.total.saturating_sub(self.headers)
    }
}

/// A stretch of time, as offsets from the start of the request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub start: Duration,
    pub end: Duration,
}

impl Span {
    pub fn duration(&self) -> Duration {
        self.end.saturating_sub(self.start)
    }
}

/// The reason phrase for a status code, like `Not Found`, if it has one.
pub fn canonical_reason(status: u16) -> Option<&'static str> {
    reqwest::StatusCode::from_u16(status).ok().and_then(|status| status.canonical_reason())
}
