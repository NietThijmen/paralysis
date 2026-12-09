//! The workspace types the UI works with, and the conversion to an HTTP request,
//! which lives in `paralysis-resolve` so the CLI shares it.

pub use paralysis_resolve::to_http;
pub use paralysis_workspace::{AuthKind, BodyKind, KeyValue, Method, Request, TreeNode};
