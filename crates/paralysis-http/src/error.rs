use std::fmt;

/// Why a request produced no response.
#[derive(Debug)]
pub enum Error {
    /// The method is not a valid HTTP token.
    InvalidMethod(String),
    /// The URL could not be parsed, or is not http(s).
    InvalidUrl { url: String, reason: String },
    /// A header name or value is not valid.
    InvalidHeader { name: String, reason: String },
    /// A redirect had a missing or unparsable `Location`.
    InvalidRedirect { from: String, location: Option<String> },
    /// More redirects than `RequestOptions::max_redirects` allowed.
    TooManyRedirects { max: usize },
    /// The request did not finish within `RequestOptions::timeout`.
    Timeout,
    /// Connecting, TLS, sending or reading the body failed.
    Transport(reqwest::Error),
    /// The client could not be set up.
    Setup(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidMethod(method) => write!(f, "invalid HTTP method `{method}`"),
            Error::InvalidUrl { url, reason } => write!(f, "invalid URL `{url}`: {reason}"),
            Error::InvalidHeader { name, reason } => write!(f, "invalid header `{name}`: {reason}"),
            Error::InvalidRedirect { from, location: Some(location) } => {
                write!(f, "redirect from {from} has an invalid Location `{location}`")
            }
            Error::InvalidRedirect { from, location: None } => {
                write!(f, "redirect from {from} has no Location header")
            }
            Error::TooManyRedirects { max } => write!(f, "stopped after {max} redirects"),
            Error::Timeout => write!(f, "request timed out"),
            Error::Setup(reason) => write!(f, "cannot set up the HTTP client: {reason}"),
            Error::Transport(err) => {
                write!(f, "{err}")?;
                // reqwest's top-level message is vague ("error sending request");
                // the useful part (DNS, refused, certificate) is in the source chain.
                let mut source = std::error::Error::source(err);
                while let Some(cause) = source {
                    write!(f, ": {cause}")?;
                    source = cause.source();
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Transport(err) => Some(err),
            _ => None,
        }
    }
}

impl From<reqwest::Error> for Error {
    fn from(err: reqwest::Error) -> Self {
        if err.is_timeout() {
            Error::Timeout
        } else {
            Error::Transport(err)
        }
    }
}
