//! An editable text field, single-line or multi-line.
//!
//! GPUI ships no text input, so this is a small one built on the platform input
//! handler (which gives IME, dead keys and the character palette for free). It is
//! based on GPUI's `input` example, extended with multiple lines, horizontal
//! scrolling, word movement and undo. It is not a code editor: no soft wrap, and
//! every edit copies the string, which is fine for URLs, header values and request
//! bodies of ordinary size. It colors JSON, XML and GraphQL tokens and `{{ variables }}`,
//! and shows a variable's value and source when the mouse rests on it.

use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    actions, anchored, deferred, div, fill, point, prelude::*, px, relative, size, App, Bounds, ClipboardItem,
    ContentMask, Context, CursorStyle, ElementId, ElementInputHandler, Entity, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, GlobalElementId, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ShapedLine,
    SharedString, Style, TextRun, UTF16Selection, UnderlineStyle, Window,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::code::{self, Language, Spans};
use crate::theme::Theme;

/// What hovering a `{{ variable }}` shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VarHint {
    pub value: SharedString,
    pub source: SharedString,
    pub error: bool,
}

/// Looks up a variable expression for coloring and hover hints.
pub type VarLookup = Rc<dyn Fn(&str) -> Option<VarHint>>;

actions!(
    text_input,
    [
        Backspace,
        Delete,
        DeleteWordLeft,
        DeleteWordRight,
        DeleteToLineStart,
        Left,
        Right,
        Up,
        Down,
        WordLeft,
        WordRight,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectWordLeft,
        SelectWordRight,
        SelectAll,
        Home,
        End,
        SelectToHome,
        SelectToEnd,
        DocumentStart,
        DocumentEnd,
        Newline,
        Indent,
        FocusNext,
        FocusPrev,
        ShowCharacterPalette,
        Paste,
        Cut,
        Copy,
        Undo,
        Redo,
    ]
);

const CONTEXT: &str = "TextInput";
const UNDO_LIMIT: usize = 200;
/// Typing within this long of the previous keystroke joins the same undo step.
const UNDO_GROUP: Duration = Duration::from_millis(800);

pub(crate) fn init(cx: &mut App) {
    let ctx = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, ctx),
        KeyBinding::new("shift-backspace", Backspace, ctx),
        KeyBinding::new("delete", Delete, ctx),
        KeyBinding::new("alt-backspace", DeleteWordLeft, ctx),
        KeyBinding::new("alt-delete", DeleteWordRight, ctx),
        KeyBinding::new("secondary-backspace", DeleteToLineStart, ctx),
        KeyBinding::new("left", Left, ctx),
        KeyBinding::new("right", Right, ctx),
        KeyBinding::new("up", Up, ctx),
        KeyBinding::new("down", Down, ctx),
        KeyBinding::new("alt-left", WordLeft, ctx),
        KeyBinding::new("alt-right", WordRight, ctx),
        KeyBinding::new("shift-left", SelectLeft, ctx),
        KeyBinding::new("shift-right", SelectRight, ctx),
        KeyBinding::new("shift-up", SelectUp, ctx),
        KeyBinding::new("shift-down", SelectDown, ctx),
        KeyBinding::new("alt-shift-left", SelectWordLeft, ctx),
        KeyBinding::new("alt-shift-right", SelectWordRight, ctx),
        KeyBinding::new("secondary-a", SelectAll, ctx),
        KeyBinding::new("home", Home, ctx),
        KeyBinding::new("end", End, ctx),
        KeyBinding::new("secondary-left", Home, ctx),
        KeyBinding::new("secondary-right", End, ctx),
        KeyBinding::new("shift-home", SelectToHome, ctx),
        KeyBinding::new("shift-end", SelectToEnd, ctx),
        KeyBinding::new("secondary-shift-left", SelectToHome, ctx),
        KeyBinding::new("secondary-shift-right", SelectToEnd, ctx),
        KeyBinding::new("secondary-up", DocumentStart, ctx),
        KeyBinding::new("secondary-down", DocumentEnd, ctx),
        KeyBinding::new("enter", Newline, ctx),
        KeyBinding::new("tab", Indent, ctx),
        KeyBinding::new("shift-tab", FocusPrev, ctx),
        KeyBinding::new("ctrl-secondary-space", ShowCharacterPalette, ctx),
        KeyBinding::new("secondary-v", Paste, ctx),
        KeyBinding::new("secondary-c", Copy, ctx),
        KeyBinding::new("secondary-x", Cut, ctx),
        KeyBinding::new("secondary-z", Undo, ctx),
        KeyBinding::new("secondary-shift-z", Redo, ctx),
    ]);
}

pub enum TextInputEvent {
    /// The user changed the text. Not emitted by [`TextInput::set_text`].
    Changed,
    /// Text was pasted into an input made with [`TextInput::intercept_paste`]; it was
    /// not inserted. The owner inserts it with [`TextInput::insert`] or uses it.
    Pasted(String),
}

struct Snapshot {
    content: String,
    selection: Range<usize>,
}

/// What the last paint produced; used to map mouse positions to offsets.
struct Layout {
    lines: Vec<ShapedLine>,
    bounds: Bounds<Pixels>,
    line_height: Pixels,
}

pub struct TextInput {
    focus_handle: FocusHandle,
    content: String,
    placeholder: SharedString,
    multiline: bool,
    borderless: bool,
    intercept_paste: bool,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    /// Remembered x position while moving up and down through lines.
    goal_x: Option<Pixels>,
    scroll_x: Pixels,
    layout: Option<Layout>,
    is_selecting: bool,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    last_typed: Option<Instant>,
    language: Language,
    variables: Option<VarLookup>,
    /// Spans for `content` as of the last paint.
    spans: Option<(String, Rc<Spans>)>,
    /// The variable under the mouse: its byte range and hint.
    hovered_var: Option<(Range<usize>, VarHint)>,
}

impl EventEmitter<TextInputEvent> for TextInput {}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TextInput {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle().tab_stop(true),
            content: String::new(),
            placeholder: SharedString::default(),
            multiline: false,
            borderless: false,
            intercept_paste: false,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            goal_x: None,
            scroll_x: px(0.),
            layout: None,
            is_selecting: false,
            undo: Vec::new(),
            redo: Vec::new(),
            last_typed: None,
            language: Language::Plain,
            variables: None,
            spans: None,
            hovered_var: None,
        }
    }

    /// Color the text as `language`.
    pub fn set_language(&mut self, language: Language, cx: &mut Context<Self>) {
        if self.language != language {
            self.language = language;
            self.spans = None;
            cx.notify();
        }
    }

    /// Resolve `{{ variables }}` for coloring (unknown ones turn red) and hover hints.
    pub fn set_variables(&mut self, lookup: Option<VarLookup>, cx: &mut Context<Self>) {
        self.variables = lookup;
        self.spans = None;
        self.hovered_var = None;
        cx.notify();
    }

    fn current_spans(&mut self) -> Rc<Spans> {
        if let Some((text, spans)) = &self.spans {
            if *text == self.content {
                return spans.clone();
            }
        }
        let lookup = self.variables.clone();
        let is_known = lookup.as_ref().map(|lookup| {
            let lookup = lookup.clone();
            move |expr: &str| lookup(expr).is_some_and(|hint| !hint.error)
        });
        let spans = Rc::new(code::spans(
            self.language,
            &self.content,
            is_known.as_ref().map(|f| f as &dyn Fn(&str) -> bool),
        ));
        self.spans = Some((self.content.clone(), spans.clone()));
        spans
    }

    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// Accept newlines; Enter inserts one and Tab indents.
    pub fn multiline(mut self) -> Self {
        self.multiline = true;
        self
    }

    /// Hand pasted text to the owner as [`TextInputEvent::Pasted`] instead of inserting it.
    pub fn intercept_paste(mut self) -> Self {
        self.intercept_paste = true;
        self
    }

    /// Insert `text` at the cursor, replacing the selection, as typing would.
    pub fn insert(&mut self, text: &str, cx: &mut Context<Self>) {
        self.edit(self.selected_range.clone(), text, false, cx);
    }

    /// Drop the border and background, for inputs inside table cells.
    pub fn borderless(mut self) -> Self {
        self.borderless = true;
        self
    }

    pub fn with_text(mut self, text: impl Into<String>) -> Self {
        self.content = self.sanitize(&text.into());
        self
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    /// Replace the whole text without emitting [`TextInputEvent::Changed`] and without
    /// an undo step, for loading a value into the field.
    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.content = self.sanitize(&text.into());
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.scroll_x = px(0.);
        self.goal_x = None;
        self.undo.clear();
        self.redo.clear();
        cx.notify();
    }

    fn sanitize(&self, text: &str) -> String {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        if self.multiline {
            text
        } else {
            text.replace('\n', " ")
        }
    }

    // ---- line geometry -------------------------------------------------------------

    /// Byte offsets where each line starts. Always at least one entry.
    fn line_starts(&self) -> Vec<usize> {
        std::iter::once(0)
            .chain(self.content.match_indices('\n').map(|(ix, _)| ix + 1))
            .collect()
    }

    fn line_of(&self, offset: usize) -> usize {
        self.content[..offset].matches('\n').count()
    }

    fn line_range(&self, line: usize) -> Range<usize> {
        let starts = self.line_starts();
        let start = starts[line.min(starts.len() - 1)];
        let end = self.content[start..].find('\n').map_or(self.content.len(), |ix| start + ix);
        start..end
    }

    fn x_for_offset(&self, offset: usize) -> Pixels {
        let Some(layout) = &self.layout else { return px(0.) };
        let line = self.line_of(offset);
        let start = self.line_range(line).start;
        layout.lines.get(line).map_or(px(0.), |shaped| shaped.x_for_index(offset - start))
    }

    fn offset_for_position(&self, position: Point<Pixels>) -> usize {
        let Some(layout) = &self.layout else { return 0 };
        if self.content.is_empty() {
            return 0;
        }
        let rows = self.line_starts().len();
        let row = ((position.y - layout.bounds.top()) / layout.line_height).floor();
        if row < 0. {
            return 0;
        }
        let row = row as usize;
        if row >= rows {
            return self.content.len();
        }
        let x = position.x - layout.bounds.left() + self.scroll_x;
        let range = self.line_range(row);
        let col = layout.lines.get(row).map_or(0, |line| line.closest_index_for_x(x));
        (range.start + col).min(range.end)
    }

    fn vertical_target(&mut self, direction: isize) -> usize {
        let cursor = self.cursor_offset();
        let line = self.line_of(cursor) as isize;
        let target = line + direction;
        if target < 0 {
            return 0;
        }
        if target as usize >= self.line_starts().len() {
            return self.content.len();
        }
        let goal = match self.goal_x {
            Some(goal) => goal,
            None => {
                let goal = self.x_for_offset(cursor);
                self.goal_x = Some(goal);
                goal
            }
        };
        let range = self.line_range(target as usize);
        let col = self
            .layout
            .as_ref()
            .and_then(|layout| layout.lines.get(target as usize))
            .map_or(0, |shaped| shaped.closest_index_for_x(goal));
        (range.start + col).min(range.end)
    }

    // ---- cursor and selection ----------------------------------------------------------

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.last_typed = None;
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.last_typed = None;
        cx.notify();
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(ix, _)| (ix < offset).then_some(ix))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(ix, _)| (ix > offset).then_some(ix))
            .unwrap_or(self.content.len())
    }

    fn previous_word(&self, offset: usize) -> usize {
        self.content
            .unicode_word_indices()
            .rev()
            .find_map(|(ix, _)| (ix < offset).then_some(ix))
            .unwrap_or(0)
    }

    fn next_word(&self, offset: usize) -> usize {
        self.content
            .unicode_word_indices()
            .find_map(|(ix, word)| (ix + word.len() > offset).then_some(ix + word.len()))
            .unwrap_or(self.content.len())
    }

    // ---- editing -------------------------------------------------------------------------

    fn push_undo(&mut self) {
        self.undo.push(Snapshot { content: self.content.clone(), selection: self.selected_range.clone() });
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// Replace `range` (byte offsets) with `text` as one user edit.
    fn edit(&mut self, range: Range<usize>, text: &str, typing: bool, cx: &mut Context<Self>) {
        let joins_previous = typing
            && self.last_typed.is_some_and(|at| at.elapsed() < UNDO_GROUP)
            && range.is_empty();
        if !joins_previous {
            self.push_undo();
        }
        self.last_typed = typing.then(Instant::now);

        let text = self.sanitize(text);
        self.content.replace_range(range.clone(), &text);
        let cursor = range.start + text.len();
        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.marked_range = None;
        self.goal_x = None;
        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }

    fn delete_selection_or(&mut self, target: usize, cx: &mut Context<Self>) {
        let range = if self.selected_range.is_empty() {
            let cursor = self.cursor_offset();
            cursor.min(target)..cursor.max(target)
        } else {
            self.selected_range.clone()
        };
        if !range.is_empty() {
            self.edit(range, "", false, cx);
        }
    }

    fn restore(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        self.content = snapshot.content;
        let end = snapshot.selection.end.min(self.content.len());
        let start = snapshot.selection.start.min(end);
        self.selected_range = start..end;
        self.selection_reversed = false;
        self.marked_range = None;
        self.last_typed = None;
        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }

    // ---- actions ---------------------------------------------------------------------------

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.previous_boundary(self.cursor_offset());
        self.delete_selection_or(target, cx);
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.next_boundary(self.cursor_offset());
        self.delete_selection_or(target, cx);
    }

    fn delete_word_left(&mut self, _: &DeleteWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.previous_word(self.cursor_offset());
        self.delete_selection_or(target, cx);
    }

    fn delete_word_right(&mut self, _: &DeleteWordRight, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.next_word(self.cursor_offset());
        self.delete_selection_or(target, cx);
    }

    fn delete_to_line_start(&mut self, _: &DeleteToLineStart, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.line_range(self.line_of(self.cursor_offset())).start;
        self.delete_selection_or(target, cx);
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx);
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), cx);
        } else {
            self.move_to(self.selected_range.end, cx);
        }
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            cx.propagate();
            return;
        }
        let target = self.vertical_target(-1);
        let goal = self.goal_x;
        self.move_to(target, cx);
        self.goal_x = goal;
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            cx.propagate();
            return;
        }
        let target = self.vertical_target(1);
        let goal = self.goal_x;
        self.move_to(target, cx);
        self.goal_x = goal;
    }

    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(self.previous_word(self.cursor_offset()), cx);
    }

    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(self.next_word(self.cursor_offset()), cx);
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            cx.propagate();
            return;
        }
        let target = self.vertical_target(-1);
        self.select_to(target, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            cx.propagate();
            return;
        }
        let target = self.vertical_target(1);
        self.select_to(target, cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_word(self.cursor_offset()), cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_word(self.cursor_offset()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.select_all_text(cx);
    }

    /// Select everything, so typing replaces it.
    pub fn select_all_text(&mut self, cx: &mut Context<Self>) {
        self.selected_range = 0..self.content.len();
        self.selection_reversed = false;
        cx.notify();
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(self.line_range(self.line_of(self.cursor_offset())).start, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(self.line_range(self.line_of(self.cursor_offset())).end, cx);
    }

    fn select_to_home(&mut self, _: &SelectToHome, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.line_range(self.line_of(self.cursor_offset())).start, cx);
    }

    fn select_to_end(&mut self, _: &SelectToEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.line_range(self.line_of(self.cursor_offset())).end, cx);
    }

    fn document_start(&mut self, _: &DocumentStart, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(0, cx);
    }

    fn document_end(&mut self, _: &DocumentEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(self.content.len(), cx);
    }

    fn newline(&mut self, _: &Newline, _: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            cx.propagate();
            return;
        }
        // Keep the current line's indentation.
        let line = self.line_range(self.line_of(self.cursor_offset()));
        let indent: String = self.content[line].chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        self.edit(self.selected_range.clone(), &format!("\n{indent}"), false, cx);
    }

    fn indent(&mut self, _: &Indent, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            self.edit(self.selected_range.clone(), "  ", false, cx);
        } else {
            window.focus_next();
        }
    }

    fn focus_prev(&mut self, _: &FocusPrev, window: &mut Window, _: &mut Context<Self>) {
        window.focus_prev();
    }

    fn focus_next(&mut self, _: &FocusNext, window: &mut Window, _: &mut Context<Self>) {
        window.focus_next();
    }

    fn show_character_palette(&mut self, _: &ShowCharacterPalette, window: &mut Window, _: &mut Context<Self>) {
        window.show_character_palette();
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            if self.intercept_paste {
                cx.emit(TextInputEvent::Pasted(text));
            } else {
                self.edit(self.selected_range.clone(), &text, false, cx);
            }
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected_range.clone()].to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected_range.clone()].to_string()));
            self.edit(self.selected_range.clone(), "", false, cx);
        }
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(snapshot) = self.undo.pop() {
            self.redo.push(Snapshot { content: self.content.clone(), selection: self.selected_range.clone() });
            self.restore(snapshot, cx);
        }
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(snapshot) = self.redo.pop() {
            self.undo.push(Snapshot { content: self.content.clone(), selection: self.selected_range.clone() });
            self.restore(snapshot, cx);
        }
    }

    // ---- mouse ---------------------------------------------------------------------------------

    fn on_mouse_down(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.is_selecting = true;
        self.goal_x = None;
        let offset = self.offset_for_position(event.position);
        if event.modifiers.shift {
            self.select_to(offset, cx);
        } else if event.click_count == 2 {
            let start = self.previous_word(offset.min(self.next_word(offset)));
            let end = self.next_word(start);
            self.selected_range = start..end;
            self.selection_reversed = false;
            cx.notify();
        } else if event.click_count >= 3 {
            self.selected_range = self.line_range(self.line_of(offset));
            self.selection_reversed = false;
            cx.notify();
        } else {
            self.move_to(offset, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.offset_for_position(event.position), cx);
            return;
        }
        let hovered = self.variable_at(event.position);
        if hovered != self.hovered_var {
            self.hovered_var = hovered;
            cx.notify();
        }
    }

    /// The variable under `position`, with what the lookup says about it.
    fn variable_at(&self, position: Point<Pixels>) -> Option<(Range<usize>, VarHint)> {
        let lookup = self.variables.as_ref()?;
        let layout = self.layout.as_ref()?;
        if !layout.bounds.contains(&position) || self.content.is_empty() {
            return None;
        }
        let offset = self.offset_for_position(position);
        paralysis_vars::template::parse(&self.content).into_iter().find_map(|segment| match segment {
            paralysis_vars::Segment::Var { expr, start, end } if (start..end).contains(&offset) => {
                let hint = lookup(expr).unwrap_or(VarHint {
                    value: "not defined".into(),
                    source: "unknown variable".into(),
                    error: true,
                });
                Some((start..end, hint))
            }
            _ => None,
        })
    }

    // ---- UTF-16 conversion for the platform input handler ---------------------------------------

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8 = 0;
        let mut utf16 = 0;
        for ch in self.content.chars() {
            if utf16 >= offset {
                break;
            }
            utf16 += ch.len_utf16();
            utf8 += ch.len_utf8();
        }
        utf8
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        self.content[..offset.min(self.content.len())].chars().map(char::len_utf16).sum()
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end)
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range| self.range_from_utf16(range))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        // Typed text arrives here; group consecutive keystrokes into one undo step.
        let typing = !new_text.contains('\n') && new_text.chars().count() <= 2;
        self.edit(range, new_text, typing, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range| self.range_from_utf16(range))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let new_text = self.sanitize(new_text);
        self.content.replace_range(range.clone(), &new_text);
        self.marked_range = (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|selected| self.range_from_utf16(selected))
            .map(|selected| range.start + selected.start..range.start + selected.end)
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        let line = self.line_of(range.start);
        let top = layout.bounds.top() + layout.line_height * line as f32;
        let left = layout.bounds.left() - self.scroll_x;
        Some(Bounds::from_corners(
            point(left + self.x_for_offset(range.start), top),
            point(left + self.x_for_offset(range.end.max(range.start)), top + layout.line_height),
        ))
    }

    fn character_index_for_point(&mut self, point: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        self.layout.as_ref()?;
        Some(self.offset_to_utf16(self.offset_for_position(point)))
    }
}

/// Paints the text, selection and cursor of a [`TextInput`].
struct InputElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    lines: Vec<ShapedLine>,
    line_height: Pixels,
    scroll_x: Pixels,
    selections: Vec<PaintQuad>,
    cursor: Option<PaintQuad>,
}

impl IntoElement for InputElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for InputElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let input = self.input.read(cx);
        let rows = if input.multiline { input.line_starts().len() } else { 1 };
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = (window.line_height() * rows as f32).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let theme = Theme::get(cx).clone();
        let input = self.input.read(cx);
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();

        let showing_placeholder = input.content.is_empty();
        let spans = self.input.update(cx, |input, _| input.current_spans());
        let input = self.input.read(cx);
        let (text, color) = if showing_placeholder {
            (input.placeholder.to_string(), theme.text_placeholder)
        } else {
            (input.content.clone(), style.color)
        };

        let mut lines = Vec::new();
        let mut start = 0;
        for line_text in text.split('\n') {
            let range = start..start + line_text.len();
            start = range.end + 1;
            let run = TextRun {
                len: 0,
                font: style.font(),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            // Underline the part of an IME composition that falls on this line.
            let marked = input
                .marked_range
                .clone()
                .filter(|_| !showing_placeholder)
                .map(|marked| marked.start.max(range.start)..marked.end.min(range.end))
                .filter(|marked| marked.start < marked.end);
            let line_spans: &[(Range<usize>, code::Token)] = if showing_placeholder { &[] } else { &spans };
            let runs = line_runs(&range, line_spans, marked, &run, &theme);
            lines.push(window.text_system().shape_line(line_text.to_string().into(), font_size, &runs, None));
        }

        // Positions in content coordinates (before horizontal scroll).
        let starts = if showing_placeholder { vec![0] } else { input.line_starts() };
        let locate = |offset: usize| -> (usize, Pixels) {
            if showing_placeholder {
                return (0, px(0.));
            }
            let row = starts.partition_point(|start| *start <= offset).saturating_sub(1);
            (row, lines[row].x_for_index(offset - starts[row]))
        };

        let cursor = input.cursor_offset();
        let (cursor_row, cursor_x) = locate(cursor);

        // Keep the cursor in view horizontally.
        let width = bounds.size.width;
        let mut scroll_x = input.scroll_x;
        let max_line_width = lines.iter().map(|line| line.width).fold(px(0.), |a, b| a.max(b));
        if cursor_x - scroll_x > width - px(4.) {
            scroll_x = cursor_x - width + px(4.);
        }
        if cursor_x < scroll_x {
            scroll_x = cursor_x;
        }
        scroll_x = scroll_x.min((max_line_width - width + px(4.)).max(px(0.))).max(px(0.));
        let origin_x = bounds.left() - scroll_x;

        let mut selections = Vec::new();
        let selected = input.selected_range.clone();
        if !selected.is_empty() {
            let (first_row, _) = locate(selected.start);
            let (last_row, _) = locate(selected.end);
            for row in first_row..=last_row {
                let row_start = starts[row];
                let row_len = lines[row].len;
                let from = if row == first_row { selected.start - row_start } else { 0 };
                let to = if row == last_row { selected.end - row_start } else { row_len };
                let mut x_end = lines[row].x_for_index(to);
                if row != last_row {
                    // Show the selected newline as a little extra width.
                    x_end += px(6.);
                }
                let top = bounds.top() + line_height * row as f32;
                selections.push(fill(
                    Bounds::from_corners(
                        point(origin_x + lines[row].x_for_index(from), top),
                        point(origin_x + x_end, top + line_height),
                    ),
                    theme.selection,
                ));
            }
        }

        let cursor = selected.is_empty().then(|| {
            fill(
                Bounds::new(
                    point(origin_x + cursor_x, bounds.top() + line_height * cursor_row as f32),
                    size(px(1.5), line_height),
                ),
                theme.cursor,
            )
        });

        PrepaintState { lines, line_height, scroll_x, selections, cursor }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(&focus_handle, ElementInputHandler::new(bounds, self.input.clone()), cx);

        let line_height = prepaint.line_height;
        let origin_x = bounds.left() - prepaint.scroll_x;
        // Let the cursor overhang the right edge by a hair so it stays visible at the end.
        let mask = Bounds::new(bounds.origin, size(bounds.size.width + px(2.), bounds.size.height));
        window.with_content_mask(Some(ContentMask { bounds: mask }), |window| {
            for selection in prepaint.selections.drain(..) {
                window.paint_quad(selection);
            }
            for (row, line) in prepaint.lines.iter().enumerate() {
                let origin = point(origin_x, bounds.top() + line_height * row as f32);
                line.paint(origin, line_height, window, cx).ok();
            }
            if focus_handle.is_focused(window) {
                if let Some(cursor) = prepaint.cursor.take() {
                    window.paint_quad(cursor);
                }
            }
        });

        let lines = std::mem::take(&mut prepaint.lines);
        let scroll_x = prepaint.scroll_x;
        self.input.update(cx, |input, _| {
            input.scroll_x = scroll_x;
            input.layout = Some(Layout { lines, bounds, line_height });
        });
    }
}

/// Text runs for the line at `range`: colored by `spans`, underlined where `marked`.
fn line_runs(
    range: &Range<usize>,
    spans: &[(Range<usize>, code::Token)],
    marked: Option<Range<usize>>,
    base: &TextRun,
    theme: &Theme,
) -> Vec<TextRun> {
    let first = spans.partition_point(|(span, _)| span.end <= range.start);
    let spans = &spans[first..];
    let mut cuts = vec![range.start, range.end];
    for (span, _) in spans.iter().take_while(|(span, _)| span.start < range.end) {
        cuts.push(span.start.clamp(range.start, range.end));
        cuts.push(span.end.clamp(range.start, range.end));
    }
    if let Some(marked) = &marked {
        cuts.push(marked.start);
        cuts.push(marked.end);
    }
    cuts.sort_unstable();
    cuts.dedup();
    let mut runs = Vec::with_capacity(cuts.len());
    for pair in cuts.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        if start >= end {
            continue;
        }
        let token = spans
            .iter()
            .take_while(|(span, _)| span.start <= start)
            .find(|(span, _)| span.start <= start && start < span.end)
            .map(|(_, token)| *token);
        let color = token.map_or(base.color, |token| token.color(theme));
        let underline = marked
            .as_ref()
            .filter(|marked| marked.start <= start && end <= marked.end)
            .map(|_| UnderlineStyle { color: Some(color), thickness: px(1.), wavy: false });
        runs.push(TextRun { len: end - start, color, underline, ..base.clone() });
    }
    if runs.is_empty() {
        runs.push(TextRun { len: 0, ..base.clone() });
    }
    runs
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        let focused = self.focus_handle.is_focused(window);
        let borderless = self.borderless;
        let hint = self.hovered_var.clone().and_then(|(range, hint)| {
            let layout = self.layout.as_ref()?;
            let line = self.line_of(range.start);
            let x = layout.bounds.left() - self.scroll_x + self.x_for_offset(range.start);
            let y = layout.bounds.top() + layout.line_height * (line as f32 + 1.) + px(4.);
            Some((point(x, y), hint))
        });

        div()
            .id("text-input")
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::delete_word_right))
            .on_action(cx.listener(Self::delete_to_line_start))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_to_home))
            .on_action(cx.listener(Self::select_to_end))
            .on_action(cx.listener(Self::document_start))
            .on_action(cx.listener(Self::document_end))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::indent))
            .on_action(cx.listener(Self::focus_next))
            .on_action(cx.listener(Self::focus_prev))
            .on_action(cx.listener(Self::show_character_palette))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !hovered && this.hovered_var.take().is_some() {
                    cx.notify();
                }
            }))
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .when(!borderless, |this| {
                this.px_2()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .bg(theme.input_background)
                    .border_color(if focused { theme.accent } else { theme.border })
            })
            .when(borderless, |this| {
                this.px_1().py_0p5().rounded_sm().border_1().border_color(if focused {
                    theme.accent
                } else {
                    gpui::transparent_black()
                })
            })
            .child(InputElement { input: cx.entity() })
            .when_some(hint, |this, (position, hint)| {
                this.child(deferred(
                    anchored().position(position).child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .px_2()
                            .py_1()
                            .max_w(px(480.))
                            .rounded_md()
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.surface)
                            .shadow_md()
                            .text_xs()
                            .child(
                                div()
                                    .font_family(theme.font_mono.clone())
                                    .text_color(if hint.error { theme.error } else { theme.text })
                                    .child(hint.value),
                            )
                            .child(div().text_color(theme.text_muted).child(hint.source)),
                    ),
                ))
            })
    }
}
