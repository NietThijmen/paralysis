//! A modal box at the top of the window: a fuzzy list to pick from (jump to a
//! request, run a command), a single text prompt (a new name), or a confirmation.

use gpui::{
    actions, div, prelude::*, px, App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding, MouseButton,
    ScrollHandle, SharedString, Subscription, Window,
};

use crate::components::text_input::{self, TextInput, TextInputEvent};
use crate::fuzzy;
use crate::theme::Theme;

actions!(palette, [SelectPrev, SelectNext, Confirm, Dismiss]);

const CONTEXT: &str = "Palette";
/// More matches than this are not drawn; typing narrows the list.
const SHOWN: usize = 200;

pub(crate) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", SelectPrev, Some(CONTEXT)),
        KeyBinding::new("down", SelectNext, Some(CONTEXT)),
        KeyBinding::new("ctrl-p", SelectPrev, Some(CONTEXT)),
        KeyBinding::new("ctrl-n", SelectNext, Some(CONTEXT)),
        KeyBinding::new("enter", Confirm, Some(CONTEXT)),
        KeyBinding::new("escape", Dismiss, Some(CONTEXT)),
    ]);
}

#[derive(Clone, Debug)]
pub struct PaletteItem {
    pub label: SharedString,
    /// Shown dimmed after the label, and matched too.
    pub detail: SharedString,
    /// Shown at the right, e.g. a shortcut or method.
    pub hint: SharedString,
}

impl PaletteItem {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self { label: label.into(), detail: SharedString::default(), hint: SharedString::default() }
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = detail.into();
        self
    }

    pub fn hint(mut self, hint: impl Into<SharedString>) -> Self {
        self.hint = hint.into();
        self
    }
}

pub enum PaletteEvent {
    /// An item of the list was chosen, by its index in the list given.
    Picked(usize),
    /// An item of the list became the selected one (by keys, typing or the mouse),
    /// by its index in the list given: a chance to preview it.
    Highlighted(usize),
    /// The prompt's text was confirmed.
    Submitted(String),
    /// The confirmation was accepted.
    Confirmed,
    Dismissed,
}

enum Mode {
    List { items: Vec<PaletteItem>, matches: Vec<usize> },
    Prompt,
    Confirm { message: SharedString, action: SharedString },
}

pub struct Palette {
    title: SharedString,
    mode: Mode,
    input: Entity<TextInput>,
    selected: usize,
    error: Option<SharedString>,
    focus_handle: FocusHandle,
    scroll: ScrollHandle,
    _subscription: Subscription,
}

impl EventEmitter<PaletteEvent> for Palette {}

impl Focusable for Palette {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Palette {
    fn build(title: &str, placeholder: &str, mode: Mode, cx: &mut Context<Self>) -> Self {
        let placeholder = placeholder.to_string();
        let input = cx.new(|cx| TextInput::new(cx).placeholder(placeholder));
        let subscription = cx.subscribe(&input, |this, _, _: &TextInputEvent, cx| this.filter(cx));
        Self {
            title: title.to_string().into(),
            mode,
            input,
            selected: 0,
            error: None,
            focus_handle: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            _subscription: subscription,
        }
    }

    /// Pick one of `items`, filtered by what is typed.
    pub fn list(title: &str, placeholder: &str, items: Vec<PaletteItem>, cx: &mut Context<Self>) -> Self {
        let matches = (0..items.len()).collect();
        Self::build(title, placeholder, Mode::List { items, matches }, cx)
    }

    /// Ask for a line of text, starting with `initial` selected.
    pub fn prompt(title: &str, initial: &str, cx: &mut Context<Self>) -> Self {
        let this = Self::build(title, "", Mode::Prompt, cx);
        let initial = initial.to_string();
        this.input.update(cx, |input, cx| {
            input.set_text(initial, cx);
            input.select_all_text(cx);
        });
        this
    }

    /// Ask to confirm `action` (the button's label), explained by `message`.
    pub fn confirm(title: &str, message: &str, action: &str, cx: &mut Context<Self>) -> Self {
        let mode = Mode::Confirm { message: message.to_string().into(), action: action.to_string().into() };
        Self::build(title, "", mode, cx)
    }

    /// Focus the text field, or the box itself for a confirmation.
    pub fn focus(&self, window: &mut Window, cx: &App) {
        match self.mode {
            Mode::Confirm { .. } => window.focus(&self.focus_handle),
            _ => window.focus(&self.input.read(cx).focus_handle(cx)),
        }
    }

    /// Whether the palette's text field has focus.
    pub fn input_focused(&self, window: &Window, cx: &App) -> bool {
        self.input.read(cx).focus_handle(cx).is_focused(window)
    }

    /// Show why the submitted text was refused, keeping the prompt open.
    pub fn set_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.error = Some(error.into());
        cx.notify();
    }

    fn filter(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        let query = self.input.read(cx).text().to_string();
        if let Mode::List { items, matches } = &mut self.mode {
            let texts: Vec<String> = items.iter().map(|item| format!("{} {}", item.label, item.detail)).collect();
            *matches = fuzzy::rank(&query, texts.iter().map(String::as_str));
            self.selected = 0;
            self.scroll.scroll_to_item(0);
        }
        self.highlight(cx);
        cx.notify();
    }

    /// Tell the owner which item is selected now.
    fn highlight(&self, cx: &mut Context<Self>) {
        if let Mode::List { matches, .. } = &self.mode {
            if let Some(ix) = matches.get(self.selected) {
                cx.emit(PaletteEvent::Highlighted(*ix));
            }
        }
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Mode::List { matches, .. } = &self.mode {
            let count = matches.len().min(SHOWN);
            if count > 0 {
                self.selected = (self.selected as isize + delta).rem_euclid(count as isize) as usize;
                self.scroll.scroll_to_item(self.selected);
                self.highlight(cx);
                cx.notify();
            }
        }
    }

    fn confirm_selection(&mut self, cx: &mut Context<Self>) {
        match &self.mode {
            Mode::List { matches, .. } => {
                if let Some(ix) = matches.get(self.selected) {
                    cx.emit(PaletteEvent::Picked(*ix));
                }
            }
            Mode::Prompt => cx.emit(PaletteEvent::Submitted(self.input.read(cx).text().trim().to_string())),
            Mode::Confirm { .. } => cx.emit(PaletteEvent::Confirmed),
        }
    }

    fn render_list(&self, items: &[PaletteItem], matches: &[usize], cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        div()
            .id("palette-items")
            .max_h(px(360.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p_1()
            .children(matches.iter().take(SHOWN).enumerate().map(|(row, ix)| {
                let item = &items[*ix];
                let selected = row == self.selected;
                div()
                    .id(row)
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .when(selected, |this| this.bg(theme.surface_selected))
                    .hover(|style| style.bg(theme.surface_hover))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered && this.selected != row {
                            this.selected = row;
                            this.highlight(cx);
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = row;
                        this.confirm_selection(cx);
                    }))
                    .child(div().flex_none().text_color(theme.text).child(item.label.clone()))
                    .child(div().flex_1().min_w_0().truncate().text_xs().text_color(theme.text_muted).child(item.detail.clone()))
                    .child(div().flex_none().text_xs().text_color(theme.text_muted).child(item.hint.clone()))
            }))
            .when(matches.is_empty(), |this| {
                this.child(div().px_2().py_1().text_color(theme.text_muted).child("Nothing matches"))
            })
    }
}

impl Render for Palette {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        let body = match &self.mode {
            Mode::List { items, matches } => {
                let (items, matches) = (items.clone(), matches.clone());
                Some(self.render_list(&items, &matches, cx).into_any_element())
            }
            Mode::Prompt => None,
            Mode::Confirm { message, action } => Some(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_3()
                    .child(div().text_color(theme.text_muted).child(message.clone()))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                div()
                                    .id("palette-cancel")
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .hover(|style| style.bg(theme.surface_hover))
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PaletteEvent::Dismissed)))
                                    .child("Cancel"),
                            )
                            .child(
                                div()
                                    .id("palette-confirm")
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .bg(theme.error)
                                    .text_color(theme.accent_text)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PaletteEvent::Confirmed)))
                                    .child(format!("{action} (↵)")),
                            ),
                    )
                    .into_any_element(),
            ),
        };
        let has_input = !matches!(self.mode, Mode::Confirm { .. });

        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &SelectPrev, _, cx| this.move_selection(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_selection(1, cx)))
            .on_action(cx.listener(|this, _: &text_input::Up, _, cx| this.move_selection(-1, cx)))
            .on_action(cx.listener(|this, _: &text_input::Down, _, cx| this.move_selection(1, cx)))
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.confirm_selection(cx)))
            .on_action(cx.listener(|this, _: &text_input::Newline, _, cx| this.confirm_selection(cx)))
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(PaletteEvent::Dismissed)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .w(px(560.))
            .flex()
            .flex_col()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .shadow_lg()
            .text_sm()
            .text_color(theme.text)
            .child(div().px_3().pt_2().text_xs().text_color(theme.text_muted).child(self.title.clone()))
            .when(has_input, |this| this.child(div().p_2().child(self.input.clone())))
            .when_some(self.error.clone(), |this, error| {
                this.child(div().px_3().pb_2().text_xs().text_color(theme.error).child(error))
            })
            .children(body)
    }
}
