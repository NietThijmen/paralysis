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

    pub fn light() -> Self {
        Self {
            background: rgb(0xffffff).into(),
            surface: rgb(0xf4f5f7).into(),
            surface_hover: rgb(0xe8eaee).into(),
            surface_selected: rgb(0xd4e2fc).into(),
            border: rgb(0xdcdfe4).into(),
            text: rgb(0x1f2329).into(),
            text_muted: rgb(0x60656e).into(),
            text_placeholder: rgb(0x9a9fa8).into(),
            input_background: rgb(0xffffff).into(),
            selection: rgba(0x3574f040).into(),
            cursor: rgb(0x1f2329).into(),
            accent: rgb(0x3574f0).into(),
            accent_hover: rgb(0x2a63d4).into(),
            error: rgb(0xc93c3c).into(),
            warning: rgb(0xb7790f).into(),
            font_mono: if cfg!(target_os = "macos") { "Menlo" } else { "monospace" }.into(),
            accent_text: rgb(0xffffff).into(),

            method_get: rgb(0x2e8a35).into(),
            method_post: rgb(0xb7790f).into(),
            method_put: rgb(0x1f6fb8).into(),
            method_patch: rgb(0x8a4fc2).into(),
            method_delete: rgb(0xc93c3c).into(),
            method_other: rgb(0x60656e).into(),

            status_success: rgb(0x2e8a35).into(),
            status_redirect: rgb(0x1f6fb8).into(),
            status_client_error: rgb(0xb7790f).into(),
            status_server_error: rgb(0xc93c3c).into(),

            phase_dns: rgb(0x1f8f8f).into(),
            phase_connect: rgb(0xd09020).into(),
            phase_tls: rgb(0x8a4fc2).into(),
            phase_waiting: rgb(0x2e8a35).into(),
            phase_download: rgb(0x3574f0).into(),

            syntax_key: rgb(0x1f5fb0).into(),
            syntax_string: rgb(0x2b7a2b).into(),
            syntax_number: rgb(0xa8600a).into(),
            syntax_keyword: rgb(0x8a3fc2).into(),
            syntax_punctuation: rgb(0x70757e).into(),
            syntax_comment: rgb(0x8a8f98).into(),
            syntax_variable: rgb(0x0f8585).into(),
            syntax_variable_error: rgb(0xc93c3c).into(),
        }
    }

    /// A theme built from a [`Palette`].
    fn from_palette(p: &Palette) -> Self {
        let c = |hex: u32| -> Hsla { rgb(hex).into() };
        Self {
            background: c(p.background),
            surface: c(p.surface),
            surface_hover: c(p.hover),
            surface_selected: c(p.selected),
            border: c(p.border),
            text: c(p.text),
            text_muted: c(p.text_muted),
            text_placeholder: c(p.placeholder),
            input_background: c(p.background),
            selection: rgba(p.selection).into(),
            cursor: c(p.cursor),
            accent: c(p.accent),
            accent_hover: c(p.accent_hover),
            error: c(p.red),
            warning: c(p.yellow),
            font_mono: if cfg!(target_os = "macos") { "Menlo" } else { "monospace" }.into(),
            accent_text: c(p.accent_text),

            method_get: c(p.green),
            method_post: c(p.orange),
            method_put: c(p.blue),
            method_patch: c(p.purple),
            method_delete: c(p.red),
            method_other: c(p.punctuation),

            status_success: c(p.green),
            status_redirect: c(p.blue),
            status_client_error: c(p.yellow),
            status_server_error: c(p.red),

            phase_dns: c(p.cyan),
            phase_connect: c(p.orange),
            phase_tls: c(p.purple),
            phase_waiting: c(p.green),
            phase_download: c(p.blue),

            syntax_key: c(p.blue),
            syntax_string: c(p.green),
            syntax_number: c(p.orange),
            syntax_keyword: c(p.purple),
            syntax_punctuation: c(p.punctuation),
            syntax_comment: c(p.comment),
            syntax_variable: c(p.cyan),
            syntax_variable_error: c(p.red),
        }
    }

    /// The theme with this id from [`THEMES`].
    pub fn by_id(id: &str) -> Option<Self> {
        match id {
            "dark" => Some(Self::dark()),
            "light" => Some(Self::light()),
            _ => PALETTES.iter().find(|(palette_id, _)| *palette_id == id).map(|(_, p)| Self::from_palette(p)),
        }
    }

    /// The theme for a `state.yaml` `theme:` value: an id from [`THEMES`], or anything
    /// else to follow the system's appearance.
    pub fn choose(setting: Option<&str>, appearance: gpui::WindowAppearance) -> Self {
        match setting.and_then(Self::by_id) {
            Some(theme) => theme,
            None => match appearance {
                gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight => Self::light(),
                gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark => Self::dark(),
            },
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

/// Every theme that can be picked: the id stored in `state.yaml`, and its name.
pub const THEMES: &[(&str, &str)] = &[
    ("dark", "Dark"),
    ("light", "Light"),
    ("catppuccin-latte", "Catppuccin Latte"),
    ("catppuccin-frappe", "Catppuccin Frappé"),
    ("catppuccin-macchiato", "Catppuccin Macchiato"),
    ("catppuccin-mocha", "Catppuccin Mocha"),
    ("dracula", "Dracula"),
    ("nord", "Nord"),
    ("gruvbox-dark", "Gruvbox Dark"),
    ("gruvbox-light", "Gruvbox Light"),
    ("solarized-dark", "Solarized Dark"),
    ("solarized-light", "Solarized Light"),
    ("tokyo-night", "Tokyo Night"),
    ("one-dark", "One Dark"),
];

/// The colors a palette-based theme is built from. Syntax and badge colors come from the
/// named hues; `selection` carries its alpha in the low byte.
struct Palette {
    background: u32,
    surface: u32,
    hover: u32,
    selected: u32,
    border: u32,
    text: u32,
    text_muted: u32,
    placeholder: u32,
    comment: u32,
    punctuation: u32,
    selection: u32,
    cursor: u32,
    accent: u32,
    accent_hover: u32,
    accent_text: u32,
    red: u32,
    orange: u32,
    yellow: u32,
    green: u32,
    cyan: u32,
    blue: u32,
    purple: u32,
}

/// Catppuccin's four flavors share one mapping onto its named colors.
const fn catppuccin(
    [rosewater, mauve, red, peach, yellow, green, teal, blue, lavender]: [u32; 9],
    [text, subtext0, overlay2, overlay1, overlay0, surface1, surface0, base, mantle, accent_text]: [u32; 10],
) -> Palette {
    Palette {
        background: base,
        surface: mantle,
        hover: surface0,
        selected: surface1,
        border: surface0,
        text,
        text_muted: subtext0,
        placeholder: overlay0,
        comment: overlay1,
        punctuation: overlay2,
        selection: (overlay2 << 8) | 0x40,
        cursor: rosewater,
        accent: mauve,
        accent_hover: lavender,
        accent_text,
        red,
        orange: peach,
        yellow,
        green,
        cyan: teal,
        blue,
        purple: mauve,
    }
}

const PALETTES: &[(&str, Palette)] = &[
    // https://catppuccin.com/palette
    (
        "catppuccin-latte",
        catppuccin(
            [0xdc8a78, 0x8839ef, 0xd20f39, 0xfe640b, 0xdf8e1d, 0x40a02b, 0x179299, 0x1e66f5, 0x7287fd],
            // Latte's crust is light grey; text on the accent uses base to stay readable.
            [0x4c4f69, 0x6c6f85, 0x7c7f93, 0x8c8fa1, 0x9ca0b0, 0xbcc0cc, 0xccd0da, 0xeff1f5, 0xe6e9ef, 0xeff1f5],
        ),
    ),
    (
        "catppuccin-frappe",
        catppuccin(
            [0xf2d5cf, 0xca9ee6, 0xe78284, 0xef9f76, 0xe5c890, 0xa6d189, 0x81c8be, 0x8caaee, 0xbabbf1],
            [0xc6d0f5, 0xa5adce, 0x949cbb, 0x838ba7, 0x737994, 0x51576d, 0x414559, 0x303446, 0x292c3c, 0x232634],
        ),
    ),
    (
        "catppuccin-macchiato",
        catppuccin(
            [0xf4dbd6, 0xc6a0f6, 0xed8796, 0xf5a97f, 0xeed49f, 0xa6da95, 0x8bd5ca, 0x8aadf4, 0xb7bdf8],
            [0xcad3f5, 0xa5adcb, 0x939ab7, 0x8087a2, 0x6e738d, 0x494d64, 0x363a4f, 0x24273a, 0x1e2030, 0x181926],
        ),
    ),
    (
        "catppuccin-mocha",
        catppuccin(
            [0xf5e0dc, 0xcba6f7, 0xf38ba8, 0xfab387, 0xf9e2af, 0xa6e3a1, 0x94e2d5, 0x89b4fa, 0xb4befe],
            [0xcdd6f4, 0xa6adc8, 0x9399b2, 0x7f849c, 0x6c7086, 0x45475a, 0x313244, 0x1e1e2e, 0x181825, 0x11111b],
        ),
    ),
    // https://draculatheme.com/spec
    (
        "dracula",
        Palette {
            background: 0x282a36,
            surface: 0x21222c,
            hover: 0x343746,
            selected: 0x44475a,
            border: 0x191a21,
            text: 0xf8f8f2,
            text_muted: 0xa4a7b8,
            placeholder: 0x6272a4,
            comment: 0x6272a4,
            punctuation: 0xa4a7b8,
            selection: 0x44475acc,
            cursor: 0xf8f8f2,
            accent: 0xbd93f9,
            accent_hover: 0xff79c6,
            accent_text: 0x282a36,
            red: 0xff5555,
            orange: 0xffb86c,
            yellow: 0xf1fa8c,
            green: 0x50fa7b,
            cyan: 0x8be9fd,
            blue: 0x8be9fd,
            purple: 0xbd93f9,
        },
    ),
    // https://www.nordtheme.com/docs/colors-and-palettes
    (
        "nord",
        Palette {
            background: 0x2e3440,
            surface: 0x292e39,
            hover: 0x3b4252,
            selected: 0x434c5e,
            border: 0x3b4252,
            text: 0xd8dee9,
            text_muted: 0x9aa3b5,
            placeholder: 0x616e88,
            comment: 0x616e88,
            punctuation: 0x8a93a6,
            selection: 0x88c0d040,
            cursor: 0xd8dee9,
            accent: 0x88c0d0,
            accent_hover: 0x8fbcbb,
            accent_text: 0x2e3440,
            red: 0xbf616a,
            orange: 0xd08770,
            yellow: 0xebcb8b,
            green: 0xa3be8c,
            cyan: 0x8fbcbb,
            blue: 0x81a1c1,
            purple: 0xb48ead,
        },
    ),
    // https://github.com/morhetz/gruvbox
    (
        "gruvbox-dark",
        Palette {
            background: 0x282828,
            surface: 0x1d2021,
            hover: 0x3c3836,
            selected: 0x504945,
            border: 0x3c3836,
            text: 0xebdbb2,
            text_muted: 0xa89984,
            placeholder: 0x7c6f64,
            comment: 0x928374,
            punctuation: 0xa89984,
            selection: 0x665c5480,
            cursor: 0xebdbb2,
            accent: 0xfabd2f,
            accent_hover: 0xd79921,
            accent_text: 0x282828,
            red: 0xfb4934,
            orange: 0xfe8019,
            yellow: 0xfabd2f,
            green: 0xb8bb26,
            cyan: 0x8ec07c,
            blue: 0x83a598,
            purple: 0xd3869b,
        },
    ),
    (
        "gruvbox-light",
        Palette {
            background: 0xfbf1c7,
            surface: 0xf2e5bc,
            hover: 0xebdbb2,
            selected: 0xd5c4a1,
            border: 0xebdbb2,
            text: 0x3c3836,
            text_muted: 0x7c6f64,
            placeholder: 0xa89984,
            comment: 0x928374,
            punctuation: 0x7c6f64,
            selection: 0xbdae9380,
            cursor: 0x3c3836,
            accent: 0x076678,
            accent_hover: 0x458588,
            accent_text: 0xfbf1c7,
            red: 0x9d0006,
            orange: 0xaf3a03,
            yellow: 0xb57614,
            green: 0x79740e,
            cyan: 0x427b58,
            blue: 0x076678,
            purple: 0x8f3f71,
        },
    ),
    // https://ethanschoonover.com/solarized
    (
        "solarized-dark",
        Palette {
            background: 0x002b36,
            surface: 0x00252e,
            hover: 0x073642,
            selected: 0x0d4a59,
            border: 0x073642,
            text: 0x93a1a1,
            text_muted: 0x839496,
            placeholder: 0x586e75,
            comment: 0x586e75,
            punctuation: 0x657b83,
            selection: 0x268bd240,
            cursor: 0x93a1a1,
            accent: 0x268bd2,
            accent_hover: 0x3a9be0,
            accent_text: 0xfdf6e3,
            red: 0xdc322f,
            orange: 0xcb4b16,
            yellow: 0xb58900,
            green: 0x859900,
            cyan: 0x2aa198,
            blue: 0x268bd2,
            purple: 0x6c71c4,
        },
    ),
    (
        "solarized-light",
        Palette {
            background: 0xfdf6e3,
            surface: 0xeee8d5,
            hover: 0xe6dfc8,
            selected: 0xd9d2bc,
            border: 0xe4ddc8,
            text: 0x073642,
            text_muted: 0x657b83,
            placeholder: 0x93a1a1,
            comment: 0x93a1a1,
            punctuation: 0x839496,
            selection: 0x268bd233,
            cursor: 0x586e75,
            accent: 0x268bd2,
            accent_hover: 0x1f78b8,
            accent_text: 0xfdf6e3,
            red: 0xdc322f,
            orange: 0xcb4b16,
            yellow: 0xb58900,
            green: 0x859900,
            cyan: 0x2aa198,
            blue: 0x268bd2,
            purple: 0x6c71c4,
        },
    ),
    // https://github.com/folke/tokyonight.nvim (night)
    (
        "tokyo-night",
        Palette {
            background: 0x1a1b26,
            surface: 0x16161e,
            hover: 0x292e42,
            selected: 0x283457,
            border: 0x292e42,
            text: 0xc0caf5,
            text_muted: 0x737aa2,
            placeholder: 0x565f89,
            comment: 0x565f89,
            punctuation: 0x9aa5ce,
            selection: 0x33467ccc,
            cursor: 0xc0caf5,
            accent: 0x7aa2f7,
            accent_hover: 0x8db0ff,
            accent_text: 0x1a1b26,
            red: 0xf7768e,
            orange: 0xff9e64,
            yellow: 0xe0af68,
            green: 0x9ece6a,
            cyan: 0x73daca,
            blue: 0x7aa2f7,
            purple: 0xbb9af7,
        },
    ),
    // Atom's One Dark
    (
        "one-dark",
        Palette {
            background: 0x282c34,
            surface: 0x21252b,
            hover: 0x2c313a,
            selected: 0x3e4451,
            border: 0x181a1f,
            text: 0xabb2bf,
            text_muted: 0x828997,
            placeholder: 0x5c6370,
            comment: 0x5c6370,
            punctuation: 0x7f848e,
            selection: 0x3e4451cc,
            cursor: 0x528bff,
            accent: 0x61afef,
            accent_hover: 0x74b9f0,
            accent_text: 0x282c34,
            red: 0xe06c75,
            orange: 0xd19a66,
            yellow: 0xe5c07b,
            green: 0x98c379,
            cyan: 0x56b6c2,
            blue: 0x61afef,
            purple: 0xc678dd,
        },
    ),
];

pub(crate) fn init(cx: &mut App) {
    cx.set_global(Theme::dark());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_theme_resolves() {
        for (id, _) in THEMES {
            assert!(Theme::by_id(id).is_some(), "{id} has no palette");
        }
        for (id, _) in PALETTES {
            assert!(THEMES.iter().any(|(listed, _)| listed == id), "{id} is not in THEMES");
        }
    }
}
