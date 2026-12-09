use gpui::{rgb, rgba, App, Global, Hsla, SharedString};

/// Colors used across the UI. Stored as a GPUI global; read it with [`Theme::get`].
#[derive(Clone, Debug)]
pub struct Theme {
    pub background: Hsla,
    pub surface: Hsla,
    pub surface_hover: Hsla,
    pub surface_selected: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub text_muted: Hsla,
    pub text_placeholder: Hsla,
    pub input_background: Hsla,
    pub selection: Hsla,
    pub cursor: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub error: Hsla,
    pub warning: Hsla,
    /// Monospaced font for URLs, bodies and headers.
    pub font_mono: SharedString,
    pub accent_text: Hsla,

    pub method_get: Hsla,
    pub method_post: Hsla,
    pub method_put: Hsla,
    pub method_patch: Hsla,
    pub method_delete: Hsla,
    pub method_other: Hsla,

    pub status_success: Hsla,
    pub status_redirect: Hsla,
    pub status_client_error: Hsla,
    pub status_server_error: Hsla,

    /// Bars in the timeline's waterfall.
    pub phase_dns: Hsla,
    pub phase_connect: Hsla,
    pub phase_tls: Hsla,
    pub phase_waiting: Hsla,
    pub phase_download: Hsla,

    /// Code: JSON keys, XML tags and GraphQL fields.
    pub syntax_key: Hsla,
    pub syntax_string: Hsla,
    pub syntax_number: Hsla,
    /// `true`, `null`, GraphQL keywords, XML attributes.
    pub syntax_keyword: Hsla,
    pub syntax_punctuation: Hsla,
    pub syntax_comment: Hsla,
    /// `{{ variables }}`.
    pub syntax_variable: Hsla,
    /// A `{{ variable }}` that cannot be resolved.
    pub syntax_variable_error: Hsla,
}

impl Global for Theme {}

impl Theme {
    pub fn dark() -> Self {
        Self {
            background: rgb(0x1e1f22).into(),
            surface: rgb(0x2b2d30).into(),
            surface_hover: rgb(0x35373b).into(),
            surface_selected: rgb(0x2e436e).into(),
            border: rgb(0x393b40).into(),
            text: rgb(0xdfe1e5).into(),
            text_muted: rgb(0x8c8f94).into(),
            text_placeholder: rgb(0x5e6166).into(),
            input_background: rgb(0x1e1f22).into(),
            selection: rgba(0x3574f066).into(),
            cursor: rgb(0xdfe1e5).into(),
            accent: rgb(0x3574f0).into(),
            accent_hover: rgb(0x4a85f5).into(),
            error: rgb(0xe06c6c).into(),
            warning: rgb(0xe0a84a).into(),
            font_mono: if cfg!(target_os = "macos") { "Menlo" } else { "monospace" }.into(),
            accent_text: rgb(0xffffff).into(),

            method_get: rgb(0x5fb865).into(),
            method_post: rgb(0xe0a84a).into(),
            method_put: rgb(0x4a9ee0).into(),
            method_patch: rgb(0xb07fe0).into(),
            method_delete: rgb(0xe06c6c).into(),
            method_other: rgb(0x8c8f94).into(),

            status_success: rgb(0x5fb865).into(),
            status_redirect: rgb(0x4a9ee0).into(),
            status_client_error: rgb(0xe0a84a).into(),
            status_server_error: rgb(0xe06c6c).into(),

            phase_dns: rgb(0x4fb3b3).into(),
            phase_connect: rgb(0xe0a84a).into(),
            phase_tls: rgb(0xb07fe0).into(),
            phase_waiting: rgb(0x5fb865).into(),
            phase_download: rgb(0x3574f0).into(),

            syntax_key: rgb(0x9cc4f5).into(),
            syntax_string: rgb(0x8fc78a).into(),
            syntax_number: rgb(0xe5b672).into(),
            syntax_keyword: rgb(0xc59ae8).into(),
            syntax_punctuation: rgb(0x8c8f94).into(),
            syntax_comment: rgb(0x6f737a).into(),
            syntax_variable: rgb(0x4fc1c1).into(),
            syntax_variable_error: rgb(0xe06c6c).into(),
        }
    }

    pub fn get(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    pub fn status_color(&self, status: u16) -> Hsla {
        match status {
            200..=299 => self.status_success,
            300..=399 => self.status_redirect,
            400..=499 => self.status_client_error,
            _ => self.status_server_error,
        }
    }
}

pub(crate) fn init(cx: &mut App) {
    cx.set_global(Theme::dark());
}
