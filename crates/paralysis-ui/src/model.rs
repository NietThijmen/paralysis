//! The workspace types the UI works with, and what the editor is told about the
//! request's context.

pub use paralysis_workspace::{
    ApiKeyIn, AuthKind, BodyKind, FormPart, KeyValue, Method, OAuthGrant, Request, Script, TreeNode,
};

/// One variable in the open request's scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedVar {
    pub name: String,
    /// The value, or why it cannot be resolved.
    pub value: Result<String, String>,
    /// Where the value comes from, e.g. `environments/dev.yaml`.
    pub source: String,
    /// Declared `!secret` or set in `local/secrets.yaml`: shown masked.
    pub secret: bool,
}

/// What the editor shows about the request's surroundings; computed by the app from
/// the workspace, the environment and the runtime values.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditorInfo {
    pub environment: Option<String>,
    pub vars: Vec<ResolvedVar>,
    /// For `auth: inherit`: what is inherited, e.g. `Bearer from requests/auth/_folder.yaml`.
    pub inherited_auth: Option<String>,
    /// Secrets of the environment that have no value.
    pub unset_secrets: Vec<String>,
}
