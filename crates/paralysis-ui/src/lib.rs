//! The GPUI front end for Paralysis.
//!
//! This crate owns everything that draws pixels. It must stay a leaf: the workspace,
//! variable and HTTP layers never depend on it, so the CLI and tests can use them
//! without pulling in GPUI.

mod actions;
mod app;
pub mod components;
mod exchange;
mod model;
mod request_editor;
mod response_view;
mod runtime;
mod sidebar;
pub mod theme;

pub use actions::*;
pub use theme::Theme;

use gpui::{App, Application};

/// Start the GUI. Blocks until the application quits.
pub fn run() {
    Application::new().run(|cx: &mut App| {
        theme::init(cx);
        actions::init(cx);
        components::init(cx);
        runtime::init(cx);
        app::open_main_window(cx);
        cx.activate(true);
    });
}
