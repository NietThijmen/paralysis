//! The GPUI front end for Paralysis.
//!
//! This crate owns everything that draws pixels. It must stay a leaf: the workspace,
//! variable and HTTP layers never depend on it, so the CLI and tests can use them
//! without pulling in GPUI.

mod actions;
mod app;
mod code;
pub mod components;
mod diff_view;
mod exchange;
mod fuzzy;
mod model;
mod palette;
mod request_editor;
mod response_view;
mod runtime;
mod sidebar;
pub mod theme;
mod watcher;

pub use actions::*;
pub use theme::Theme;

use gpui::{App, Application};

/// Start the GUI for the workspace found from `start_dir` upwards. Blocks until the
/// application quits.
pub fn run(start_dir: std::path::PathBuf) {
    Application::new().run(|cx: &mut App| {
        theme::init(cx);
        actions::init(cx);
        components::init(cx);
        palette::init(cx);
        runtime::init(cx);
        app::open_main_window(start_dir, cx);
        cx.activate(true);
    });
}
