use std::rc::Rc;

use gpui::{anchored, deferred, div, prelude::*, px, App, ElementId, Pixels, Point, SharedString, Window};

use crate::theme::Theme;

type Handler = Rc<dyn Fn(usize, &mut Window, &mut App)>;
type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;

/// A popup list of choices. Stateless: the owner decides when it is open, renders it
/// right after the element it belongs to (in a flex column, so it lands below), and
/// closes it from `on_select` or `on_dismiss`.
#[derive(IntoElement)]
pub struct PopupMenu {
    id: ElementId,
    items: Vec<SharedString>,
    selected: Option<usize>,
    on_select: Option<Handler>,
    on_dismiss: Option<Dismiss>,
    position: Option<Point<Pixels>>,
}

impl PopupMenu {
    /// Open at a window position, e.g. where a right click happened.
    pub fn at(mut self, position: Point<Pixels>) -> Self {
        self.position = Some(position);
        self
    }

    pub fn new(id: impl Into<ElementId>, items: impl IntoIterator<Item = impl Into<SharedString>>) -> Self {
        Self {
            id: id.into(),
            items: items.into_iter().map(Into::into).collect(),
            selected: None,
            on_select: None,
            on_dismiss: None,
            position: None,
        }
    }

    pub fn selected(mut self, index: Option<usize>) -> Self {
        self.selected = index;
        self
    }

    pub fn on_select(mut self, handler: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }

    pub fn on_dismiss(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for PopupMenu {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        let on_dismiss = self.on_dismiss.clone();

        let items = self.items.into_iter().enumerate().map(|(ix, label)| {
            let on_select = self.on_select.clone();
            let selected = self.selected == Some(ix);
            div()
                .id(ix)
                .px_3()
                .py_1()
                .rounded_sm()
                .cursor_pointer()
                .when(selected, |this| this.text_color(theme.accent_hover))
                .hover(|style| style.bg(theme.surface_hover))
                .when_some(on_select, |this, on_select| this.on_click(move |_, window, cx| on_select(ix, window, cx)))
                .child(label)
        });

        let anchor = anchored().snap_to_window_with_margin(px(8.));
        let anchor = match self.position {
            Some(position) => anchor.position(position),
            None => anchor,
        };
        deferred(
            anchor.child(
                div()
                    .id(self.id)
                    .occlude()
                    .mt_1()
                    .p_1()
                    .min_w(px(120.))
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.surface)
                    .shadow_lg()
                    .text_sm()
                    .text_color(theme.text)
                    .when_some(on_dismiss, |this, on_dismiss| {
                        this.on_mouse_down_out(move |_, window, cx| on_dismiss(window, cx))
                    })
                    .children(items),
            ),
        )
        .with_priority(1)
    }
}

/// A row of mutually exclusive pills, for choosing a body or auth kind.
#[derive(IntoElement)]
pub struct Segmented {
    id: ElementId,
    items: Vec<SharedString>,
    selected: usize,
    on_select: Option<Handler>,
}

impl Segmented {
    pub fn new(id: impl Into<ElementId>, items: impl IntoIterator<Item = impl Into<SharedString>>) -> Self {
        Self { id: id.into(), items: items.into_iter().map(Into::into).collect(), selected: 0, on_select: None }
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

impl RenderOnce for Segmented {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        div()
            .id(self.id)
            .flex()
            .flex_none()
            .p_0p5()
            .gap_0p5()
            .rounded_md()
            .bg(theme.input_background)
            .border_1()
            .border_color(theme.border)
            .text_xs()
            .children(self.items.into_iter().enumerate().map(|(ix, label)| {
                let selected = ix == self.selected;
                let on_select = self.on_select.clone();
                div()
                    .id(ix)
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .cursor_pointer()
                    .when(selected, |this| this.bg(theme.surface_selected).text_color(theme.text))
                    .when(!selected, |this| {
                        this.text_color(theme.text_muted).hover(|style| style.text_color(theme.text))
                    })
                    .when_some(on_select, |this, on_select| this.on_click(move |_, window, cx| on_select(ix, window, cx)))
                    .child(label)
            }))
    }
}
