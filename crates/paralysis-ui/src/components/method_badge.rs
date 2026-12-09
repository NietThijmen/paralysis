use gpui::{div, prelude::*, App, FontWeight, Hsla, SharedString, Window};

use crate::model::Method;
use crate::theme::Theme;

/// A colored HTTP method label, e.g. `GET` in green.
#[derive(IntoElement)]
pub struct MethodBadge {
    label: SharedString,
    method: Method,
}

impl MethodBadge {
    pub(crate) fn new(method: &Method) -> Self {
        Self {
            label: SharedString::from(method.as_str().to_string()),
            method: method.clone(),
        }
    }
}

fn method_color(method: &Method, theme: &Theme) -> Hsla {
    match method {
        Method::Get => theme.method_get,
        Method::Post => theme.method_post,
        Method::Put => theme.method_put,
        Method::Patch => theme.method_patch,
        Method::Delete => theme.method_delete,
        Method::Head | Method::Options | Method::Custom(_) => theme.method_other,
    }
}

impl RenderOnce for MethodBadge {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let color = method_color(&self.method, Theme::get(cx));
        div()
            .flex_none()
            .text_xs()
            .font_weight(FontWeight::BOLD)
            .text_color(color)
            .child(self.label)
    }
}
