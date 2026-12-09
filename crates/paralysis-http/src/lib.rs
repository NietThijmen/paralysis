//! The HTTP layer for Paralysis.
//!
//! This crate takes a request whose variables are already resolved, sends it and
//! records what happened: the response, each redirect hop and the timing. It knows
//! nothing about workspaces, YAML or the UI, so the GUI, the CLI and tests share it.
//!
//! Sending is async and needs a tokio runtime (reqwest's requirement). To cancel a
//! request in flight, drop its future or abort the task it runs on.

mod client;
mod error;
mod request;
mod response;

pub use client::HttpClient;
pub use error::Error;
pub use request::{Body, HttpRequest, RequestOptions};
pub use response::{HttpResponse, RedirectHop, Timing};

/// Headers as ordered name/value pairs: duplicates and the order written are kept.
pub type Headers = Vec<(String, String)>;
