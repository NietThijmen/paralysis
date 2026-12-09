use std::rc::Rc;

use gpui::{div, prelude::*, px, App, ElementId, SharedString, Window};

use crate::theme::Theme;

type OnSelect = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// A horizontal row of tabs. Stateless: the owner keeps the selected index.
#[derive(IntoElement)]
pub struct TabBar {
    id: ElementId,
    labels: Vec<SharedString>,
    selected: usize,
    on_select: Option<OnSelect>,
}

impl TabBar {
    pub fn new(id: impl Into<ElementId>, labels: impl IntoIterator<Item = impl Into<SharedString>>) -> Self {
        Self {
            id: id.into(),
            labels: labels.into_iter().map(Into::into).collect(),
            selected: 0,
            on_select: None,
        }
    }

    pub fn selected(mut self, index: usize) -> Self {
        self.selected = index;
        self
    }

    pub fn on_select(mut self, handler: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for TabBar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        div()
            .id(self.id)
            .flex()
            .flex_wrap()
            .gap_x_3()
            .px_3()
            .border_b_1()
            .border_color(theme.border)
            .text_sm()
            .children(self.labels.into_iter().enumerate().map(|(ix, label)| {
                let selected = ix == self.selected;
                let on_select = self.on_select.clone();
                div()
                    .id(ix)
                    .py_1p5()
                    .cursor_pointer()
                    .border_b(px(2.))
                    .when(selected, |tab| {
                        tab.border_color(theme.accent).text_color(theme.text)
                    })
                    .when(!selected, |tab| {
                        tab.border_color(gpui::transparent_black())
                            .text_color(theme.text_muted)
                            .hover(|style| style.text_color(theme.text))
                    })
                    .when_some(on_select, |tab, on_select| {
                        tab.on_click(move |_, window, cx| on_select(ix, window, cx))
                    })
                    .child(label)
            }))
    }
}
