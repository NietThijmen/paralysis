use std::time::Duration;

use crate::Headers;

/// A request ready to send: variables resolved, URL absolute, auth already turned
/// into headers or query parameters by the caller.
#[derive(Clone, Debug)]
pub struct HttpRequest {
    /// `GET`, `POST`, ... or any custom token.
    pub method: String,
    /// Absolute http(s) URL. It may already carry a query string.
    pub url: String,
    /// Appended to the URL's query, in order.
    pub query: Vec<(String, String)>,
    pub headers: Headers,
    pub body: Body,
    pub options: RequestOptions,
}

impl HttpRequest {
    pub fn new(method: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            method: method.into(),
            url: url.into(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Body::None,
            options: RequestOptions::default(),
        }
    }

    pub fn query(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.query.push((name.into(), value.into()));
        self
    }

    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn body(mut self, body: Body) -> Self {
        self.body = body;
        self
    }

    pub fn options(mut self, options: RequestOptions) -> Self {
        self.options = options;
        self
    }
}

/// The encoded request body. Higher layers turn json/form/multipart/file bodies into
/// bytes and a content type; this layer only sends them.
#[derive(Clone, Debug, Default)]
pub enum Body {
    #[default]
    None,
    Bytes {
        /// Sent as `Content-Type` unless the request sets that header itself.
        content_type: Option<String>,
        data: Vec<u8>,
    },
}

impl Body {
    pub fn json(text: impl Into<String>) -> Self {
        Self::with_type("application/json", text.into().into_bytes())
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self::with_type("text/plain; charset=utf-8", text.into().into_bytes())
    }

    pub fn with_type(content_type: impl Into<String>, data: Vec<u8>) -> Self {
        Body::Bytes { content_type: Some(content_type.into()), data }
    }

    pub fn is_none(&self) -> bool {
        matches!(self, Body::None)
    }
}

/// Per-request settings; the defaults match `config.yaml`'s documented defaults.
#[derive(Clone, Debug)]
pub struct RequestOptions {
    /// Covers the whole exchange, redirects and body included. `None` waits forever.
    pub timeout: Option<Duration>,
    pub follow_redirects: bool,
    pub max_redirects: usize,
    pub verify_tls: bool,
}

impl Default for RequestOptions {
    fn default() -> Self {
        Self {
            timeout: Some(Duration::from_secs(30)),
            follow_redirects: true,
            max_redirects: 10,
            verify_tls: true,
        }
    }
}
