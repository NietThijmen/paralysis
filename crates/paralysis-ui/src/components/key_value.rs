use gpui::{div, prelude::*, px, App, Context, Entity, EventEmitter, SharedString, Subscription, Window};

use crate::components::text_input::{TextInput, TextInputEvent};
use crate::model::KeyValue;
use crate::theme::Theme;

pub enum KeyValueEvent {
    Changed,
}

struct Row {
    enabled: bool,
    name: Entity<TextInput>,
    value: Entity<TextInput>,
    _subscriptions: [Subscription; 2],
}

/// An editable table of name/value rows with an enable toggle, as used for query
/// parameters and headers. There is always one blank row at the end; typing into it
/// turns it into a real row and adds a new blank one.
pub struct KeyValueEditor {
    rows: Vec<Row>,
    name_placeholder: SharedString,
    value_placeholder: SharedString,
}

impl EventEmitter<KeyValueEvent> for KeyValueEditor {}

impl KeyValueEditor {
    pub fn new(
        name_placeholder: impl Into<SharedString>,
        value_placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            rows: Vec::new(),
            name_placeholder: name_placeholder.into(),
            value_placeholder: value_placeholder.into(),
        };
        this.ensure_blank_row(cx);
        this
    }

    /// Replace every row, without emitting [`KeyValueEvent::Changed`].
    pub fn set_rows(&mut self, rows: &[KeyValue], cx: &mut Context<Self>) {
        self.rows.clear();
        for row in rows {
            self.push_row(row, cx);
        }
        self.ensure_blank_row(cx);
        cx.notify();
    }

    /// The rows as edited, the trailing blank row excluded.
    pub fn rows(&self, cx: &App) -> Vec<KeyValue> {
        let mut rows: Vec<KeyValue> = self
            .rows
            .iter()
            .map(|row| KeyValue {
                name: row.name.read(cx).text().to_string(),
                value: row.value.read(cx).text().to_string(),
                enabled: row.enabled,
            })
            .collect();
        if rows.last().is_some_and(|row| row.name.is_empty() && row.value.is_empty()) {
            rows.pop();
        }
        rows
    }

    fn push_row(&mut self, row: &KeyValue, cx: &mut Context<Self>) {
        let name_placeholder = self.name_placeholder.clone();
        let value_placeholder = self.value_placeholder.clone();
        let name = cx.new(|cx| TextInput::new(cx).borderless().placeholder(name_placeholder).with_text(&row.name));
        let value = cx.new(|cx| TextInput::new(cx).borderless().placeholder(value_placeholder).with_text(&row.value));
        let changed = |this: &mut Self, _: Entity<TextInput>, _: &TextInputEvent, cx: &mut Context<Self>| {
            this.ensure_blank_row(cx);
            cx.emit(KeyValueEvent::Changed);
        };
        let subscriptions = [cx.subscribe(&name, changed), cx.subscribe(&value, changed)];
        self.rows.push(Row { enabled: row.enabled, name, value, _subscriptions: subscriptions });
    }

    fn is_blank(&self, row: &Row, cx: &App) -> bool {
        row.name.read(cx).text().is_empty() && row.value.read(cx).text().is_empty()
    }

    fn ensure_blank_row(&mut self, cx: &mut Context<Self>) {
        let has_blank = self.rows.last().is_some_and(|row| self.is_blank(row, cx));
        if !has_blank {
            self.push_row(&KeyValue { enabled: true, ..Default::default() }, cx);
            cx.notify();
        }
    }

    fn toggle(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get_mut(ix) {
            row.enabled = !row.enabled;
            cx.emit(KeyValueEvent::Changed);
            cx.notify();
        }
    }

    fn remove(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.rows.len() {
            self.rows.remove(ix);
            self.ensure_blank_row(cx);
            cx.emit(KeyValueEvent::Changed);
            cx.notify();
        }
    }
}

impl Render for KeyValueEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        let last = self.rows.len().saturating_sub(1);

        let rows = self.rows.iter().enumerate().map(|(ix, row)| {
            let trailing = ix == last;
            let enabled = row.enabled;
            div()
                .flex()
                .items_center()
                .gap_1()
                .py_0p5()
                .border_b_1()
                .border_color(theme.border)
                .when(!enabled, |this| this.opacity(0.5))
                .child(
                    div()
                        .id(("kv-toggle", ix))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(14.))
                        .rounded_sm()
                        .border_1()
                        .text_xs()
                        .when(trailing, |this| this.invisible())
                        .when(enabled, |this| this.bg(theme.accent).border_color(theme.accent).text_color(theme.accent_text).child("✓"))
                        .when(!enabled, |this| this.border_color(theme.text_muted))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle(ix, cx))),
                )
                .child(div().w(gpui::relative(0.4)).flex_none().child(row.name.clone()))
                .child(div().flex_1().min_w_0().child(row.value.clone()))
                .child(
                    div()
                        .id(("kv-remove", ix))
                        .flex_none()
                        .w(px(18.))
                        .text_center()
                        .text_color(theme.text_muted)
                        .when(trailing, |this| this.invisible())
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.error))
                        .on_click(cx.listener(move |this, _, _, cx| this.remove(ix, cx)))
                        .child("×"),
                )
        });

        div().flex().flex_col().w_full().font_family(theme.font_mono.clone()).children(rows)
    }
}

