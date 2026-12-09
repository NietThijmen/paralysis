//! Building blocks shared by the panes.

mod key_value;
mod menu;
mod method_badge;
mod tab_bar;
pub mod text_input;

pub use key_value::{KeyValueEditor, KeyValueEvent};
pub use menu::{PopupMenu, Segmented};
pub use method_badge::MethodBadge;
pub use tab_bar::TabBar;
pub use text_input::{TextInput, TextInputEvent};

pub(crate) fn init(cx: &mut gpui::App) {
    text_input::init(cx);
}
