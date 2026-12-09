use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{div, prelude::*, Action, Context, Entity, EventEmitter, Focusable, SharedString, Subscription, Window};

use crate::actions::{CancelRequest, SendRequest};
use crate::components::{
    KeyValueEditor, KeyValueEvent, MethodBadge, PopupMenu, Segmented, TabBar, TextInput, TextInputEvent,
};
use crate::model::{AuthKind, BodyKind, Method, Request};
use crate::theme::Theme;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Params,
    Headers,
    Auth,
    Body,
    Vars,
    Extract,
    Assert,
    Docs,
}

const TABS: [Tab; 8] = [Tab::Params, Tab::Headers, Tab::Auth, Tab::Body, Tab::Vars, Tab::Extract, Tab::Assert, Tab::Docs];

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Tab::Params => "Params",
            Tab::Headers => "Headers",
            Tab::Auth => "Auth",
            Tab::Body => "Body",
            Tab::Vars => "Vars",
            Tab::Extract => "Extract",
            Tab::Assert => "Assert",
            Tab::Docs => "Docs",
        }
    }
}

pub enum EditorEvent {
    /// The open request was edited. `dirty` is false when the edits were undone.
    Edited { id: String, dirty: bool },
}

/// Method, URL and the tabbed editor for the open request.
///
/// Edits are kept in memory per request, so switching away and back keeps them until
/// they are saved.
pub struct RequestEditor {
    /// The request as loaded, to tell whether the draft differs.
    original: Option<Request>,
    /// The request as edited; what Send sends.
    draft: Option<Request>,
    drafts: HashMap<String, Request>,
    /// A request file that could not be read, shown instead of an editor.
    invalid: Option<(PathBuf, SharedString)>,
    save_error: Option<SharedString>,
    active_tab: Tab,
    method_menu_open: bool,
    sending: bool,
    body_error: Option<SharedString>,

    url: Entity<TextInput>,
    query: Entity<KeyValueEditor>,
    headers: Entity<KeyValueEditor>,
    token: Entity<TextInput>,
    username: Entity<TextInput>,
    password: Entity<TextInput>,
    body: Entity<TextInput>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<EditorEvent> for RequestEditor {}

impl RequestEditor {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let url = cx.new(|cx| TextInput::new(cx).placeholder("https://example.com/path or /relative"));
        let query = cx.new(|cx| KeyValueEditor::new("name", "value", cx));
        let headers = cx.new(|cx| KeyValueEditor::new("Header", "value", cx));
        let token = cx.new(|cx| TextInput::new(cx).placeholder("token"));
        let username = cx.new(|cx| TextInput::new(cx).placeholder("username"));
        let password = cx.new(|cx| TextInput::new(cx).placeholder("password"));
        let body = cx.new(|cx| TextInput::new(cx).multiline().placeholder("Request body"));

        let mut subscriptions = Vec::new();
        for input in [&url, &token, &username, &password, &body] {
            subscriptions.push(cx.subscribe(input, |this, _, _: &TextInputEvent, cx| this.sync_from_inputs(cx)));
        }
        for table in [&query, &headers] {
            subscriptions.push(cx.subscribe(table, |this, _, _: &KeyValueEvent, cx| this.sync_from_inputs(cx)));
        }

        Self {
            original: None,
            draft: None,
            drafts: HashMap::new(),
            invalid: None,
            save_error: None,
            active_tab: Tab::Params,
            method_menu_open: false,
            sending: false,
            body_error: None,
            url,
            query,
            headers,
            token,
            username,
            password,
            body,
            _subscriptions: subscriptions,
        }
    }

    /// Show `request`, or the edits made to it earlier in this session.
    pub fn open(&mut self, request: Request, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.drafts.get(&request.id).cloned().unwrap_or_else(|| request.clone());
        self.original = Some(request);
        self.invalid = None;
        self.save_error = None;
        self.method_menu_open = false;
        self.body_error = None;
        self.load_inputs(&draft, cx);
        self.draft = Some(draft);
        // Start where most edits happen.
        if self.active_tab == Tab::Body && self.draft.as_ref().is_some_and(|d| d.body.kind == BodyKind::None) {
            self.active_tab = Tab::Params;
        }
        let url_focus = self.url.read(cx).focus_handle(cx);
        window.focus(&url_focus);
        cx.notify();
    }

    /// Show why a request file could not be read, instead of editing it.
    pub fn show_invalid(&mut self, file: PathBuf, error: String, cx: &mut Context<Self>) {
        self.original = None;
        self.draft = None;
        self.method_menu_open = false;
        self.invalid = Some((file, error.into()));
        cx.notify();
    }

    /// Close whatever is open, e.g. after the workspace was replaced.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.original = None;
        self.draft = None;
        self.drafts.clear();
        self.invalid = None;
        self.save_error = None;
        cx.notify();
    }

    /// The request as currently edited.
    pub fn request(&self) -> Option<&Request> {
        self.draft.as_ref()
    }

    /// Whether the open request has edits that are not saved.
    pub fn is_dirty(&self) -> bool {
        match (&self.draft, &self.original) {
            (Some(draft), Some(original)) => !draft.same_content(original),
            _ => false,
        }
    }

    /// The open request was written to disk as `saved`: it is the new original.
    pub fn mark_saved(&mut self, saved: Request, cx: &mut Context<Self>) {
        self.save_error = None;
        if let Some(draft) = self.draft.as_mut().filter(|draft| draft.id == saved.id) {
            draft.file = saved.file.clone();
            self.original = Some(saved);
            self.draft_changed(cx);
        }
    }

    pub fn set_save_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.save_error = Some(error.into());
        cx.notify();
    }

    pub fn set_sending(&mut self, sending: bool, cx: &mut Context<Self>) {
        if self.sending != sending {
            self.sending = sending;
            cx.notify();
        }
    }

    fn load_inputs(&mut self, request: &Request, cx: &mut Context<Self>) {
        self.url.update(cx, |input, cx| input.set_text(request.url.clone(), cx));
        self.query.update(cx, |table, cx| table.set_rows(&request.query, cx));
        self.headers.update(cx, |table, cx| table.set_rows(&request.headers, cx));
        self.token.update(cx, |input, cx| input.set_text(request.auth.token.clone(), cx));
        self.username.update(cx, |input, cx| input.set_text(request.auth.username.clone(), cx));
        self.password.update(cx, |input, cx| input.set_text(request.auth.password.clone(), cx));
        self.body.update(cx, |input, cx| input.set_text(request.body.content.clone(), cx));
    }

    /// Copy the inputs into the draft after an edit.
    fn sync_from_inputs(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.as_mut() else { return };
        draft.url = self.url.read(cx).text().to_string();
        draft.query = self.query.read(cx).rows(cx);
        draft.headers = self.headers.read(cx).rows(cx);
        draft.auth.token = self.token.read(cx).text().to_string();
        draft.auth.username = self.username.read(cx).text().to_string();
        draft.auth.password = self.password.read(cx).text().to_string();
        draft.body.content = self.body.read(cx).text().to_string();
        self.body_error = None;
        self.draft_changed(cx);
    }

    fn draft_changed(&mut self, cx: &mut Context<Self>) {
        let (Some(draft), Some(original)) = (&self.draft, &self.original) else { return };
        let dirty = !draft.same_content(original);
        if dirty {
            self.drafts.insert(draft.id.clone(), draft.clone());
        } else {
            self.drafts.remove(&draft.id);
        }
        cx.emit(EditorEvent::Edited { id: draft.id.clone(), dirty });
        cx.notify();
    }

    fn set_method(&mut self, method: Method, cx: &mut Context<Self>) {
        self.method_menu_open = false;
        if let Some(draft) = self.draft.as_mut() {
            draft.method = method;
        }
        self.draft_changed(cx);
    }

    fn set_body_kind(&mut self, kind: BodyKind, cx: &mut Context<Self>) {
        if let Some(draft) = self.draft.as_mut() {
            draft.body.kind = kind;
        }
        self.body_error = None;
        self.draft_changed(cx);
    }

    fn set_auth_kind(&mut self, kind: AuthKind, cx: &mut Context<Self>) {
        if let Some(draft) = self.draft.as_mut() {
            draft.auth.kind = kind;
        }
        self.draft_changed(cx);
    }

    fn format_body(&mut self, cx: &mut Context<Self>) {
        let text = self.body.read(cx).text().to_string();
        match serde_json::from_str::<serde_json::Value>(&text).and_then(|value| serde_json::to_string_pretty(&value)) {
            Ok(pretty) => {
                if pretty != text {
                    self.body.update(cx, |input, cx| input.set_text(pretty, cx));
                    self.sync_from_inputs(cx);
                }
            }
            Err(err) => {
                self.body_error = Some(format!("Not valid JSON: {err}").into());
                cx.notify();
            }
        }
    }

    fn render_url_bar(&self, request: &Request, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        let editor = cx.entity().downgrade();

        let method_button = div()
            .flex()
            .flex_col()
            .flex_none()
            .child(
                div()
                    .id("method")
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.surface_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.method_menu_open = !this.method_menu_open;
                        cx.notify();
                    }))
                    .child(MethodBadge::new(&request.method))
                    .child(div().text_xs().text_color(theme.text_muted).child("▾")),
            )
            .when(self.method_menu_open, |this| {
                let selected = Method::COMMON.iter().position(|m| *m == request.method);
                let pick = editor.clone();
                let dismiss = editor.clone();
                this.child(
                    PopupMenu::new("method-menu", Method::COMMON.iter().map(|m| m.as_str().to_string()))
                        .selected(selected)
                        .on_select(move |ix, _, cx| {
                            pick.update(cx, |this, cx| this.set_method(Method::COMMON[ix].clone(), cx)).ok();
                        })
                        .on_dismiss(move |_, cx| {
                            dismiss
                                .update(cx, |this, cx| {
                                    this.method_menu_open = false;
                                    cx.notify();
                                })
                                .ok();
                        }),
                )
            });

        let (label, action, bg): (_, Box<dyn Action>, _) = if self.sending {
            ("Cancel", CancelRequest.boxed_clone(), theme.surface_hover)
        } else {
            ("Send", SendRequest.boxed_clone(), theme.accent)
        };
        let send_button = div()
            .id("send")
            .flex_none()
            .px_3()
            .py_1()
            .rounded_md()
            .bg(bg)
            .text_sm()
            .text_color(theme.accent_text)
            .cursor_pointer()
            .hover(move |style| style.opacity(0.9))
            .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
            .child(label);

        div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1p5()
            .border_b_1()
            .border_color(theme.border)
            .child(method_button)
            .child(div().flex_1().min_w_0().text_sm().font_family(theme.font_mono.clone()).child(self.url.clone()))
            .child(send_button)
    }

    fn render_tab_content(&self, request: &Request, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = Theme::get(cx).clone();
        let editor = cx.entity().downgrade();
        let muted = |text: &str| div().text_color(theme.text_muted).child(text.to_string());
        let labeled = |label: &str, input: Entity<TextInput>| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_xs().text_color(theme.text_muted).child(label.to_string()))
                .child(div().font_family(theme.font_mono.clone()).child(input))
        };

        match self.active_tab {
            Tab::Params => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(muted("Query parameters, appended to the URL"))
                .child(self.query.clone())
                .into_any_element(),
            Tab::Headers => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(muted("Content-Type is set from the body type unless a header sets it"))
                .child(self.headers.clone())
                .into_any_element(),
            Tab::Auth => {
                let kind = request.auth.kind;
                let fields = match kind {
                    AuthKind::Inherit => {
                        muted("Uses the folder's auth. Folder auth is not applied yet, so this sends no auth.")
                            .into_any_element()
                    }
                    AuthKind::None => muted("No auth. Set an Authorization header yourself, or pick a type.").into_any_element(),
                    AuthKind::Bearer => labeled("Token", self.token.clone()).into_any_element(),
                    AuthKind::Basic => div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(labeled("Username", self.username.clone()))
                        .child(labeled("Password", self.password.clone()))
                        .into_any_element(),
                    other => muted(&format!("{} auth is edited in the request file.", other.label())).into_any_element(),
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        Segmented::new("auth-kind", AuthKind::ALL.map(AuthKind::label))
                            .selected(AuthKind::ALL.iter().position(|k| *k == kind).unwrap_or(0))
                            .on_select(move |ix, _, cx| {
                                editor.update(cx, |this, cx| this.set_auth_kind(AuthKind::ALL[ix], cx)).ok();
                            }),
                    )
                    .child(fields)
                    .when(matches!(kind, AuthKind::Bearer | AuthKind::Basic), |this| {
                        this.child(muted("An Authorization header in the Headers tab takes precedence."))
                    })
                    .into_any_element()
            }
            Tab::Body => {
                let kind = request.body.kind;
                let format_editor = editor.clone();
                let toolbar = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        Segmented::new("body-kind", BodyKind::ALL.map(BodyKind::label))
                            .selected(BodyKind::ALL.iter().position(|k| *k == kind).unwrap_or(0))
                            .on_select(move |ix, _, cx| {
                                editor.update(cx, |this, cx| this.set_body_kind(BodyKind::ALL[ix], cx)).ok();
                            }),
                    )
                    .when(kind == BodyKind::Json, |this| {
                        this.child(
                            div()
                                .id("format-json")
                                .text_xs()
                                .text_color(theme.text_muted)
                                .cursor_pointer()
                                .hover(|style| style.text_color(theme.text))
                                .on_click(move |_, _, cx| {
                                    format_editor.update(cx, |this, cx| this.format_body(cx)).ok();
                                })
                                .child("Format JSON"),
                        )
                    });
                let content = match kind {
                    BodyKind::None => muted("This request has no body.").into_any_element(),
                    _ => div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .when(kind == BodyKind::Form, |this| {
                            this.child(muted("One name=value pair per line; encoded when sent."))
                        })
                        .child(div().font_family(theme.font_mono.clone()).child(self.body.clone()))
                        .when_some(self.body_error.clone(), |this, error| {
                            this.child(div().text_xs().text_color(theme.error).child(error))
                        })
                        .into_any_element(),
                };
                div().flex().flex_col().gap_2().child(toolbar).child(content).into_any_element()
            }
            tab => muted(&format!("{} is not implemented yet.", tab.label())).into_any_element(),
        }
    }
}

impl Render for RequestEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();

        if let Some((file, error)) = &self.invalid {
            return div()
                .flex()
                .flex_col()
                .gap_2()
                .size_full()
                .p_4()
                .text_sm()
                .child(div().text_color(theme.error).child("This request file could not be read"))
                .child(div().text_color(theme.text_muted).font_family(theme.font_mono.clone()).child(file.display().to_string()))
                .child(div().font_family(theme.font_mono.clone()).child(error.clone()))
                .child(div().text_color(theme.text_muted).child("Fix the file on disk and reopen Paralysis to load it."))
                .into_any_element();
        }

        let Some(request) = self.draft.clone() else {
            return div()
                .flex()
                .size_full()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme.text_muted)
                .child("Select a request in the sidebar")
                .into_any_element();
        };

        let count = |n: usize| if n == 0 { String::new() } else { format!(" {n}") };
        let enabled = |rows: &[crate::model::KeyValue]| rows.iter().filter(|r| r.enabled && !r.name.is_empty()).count();
        let labels = TABS.map(|tab| match tab {
            Tab::Params => format!("Params{}", count(enabled(&request.query))),
            Tab::Headers => format!("Headers{}", count(enabled(&request.headers))),
            Tab::Auth if matches!(request.auth.kind, AuthKind::Bearer | AuthKind::Basic) => "Auth •".to_string(),
            Tab::Body if request.body.kind != BodyKind::None => "Body •".to_string(),
            tab => tab.label().to_string(),
        });

        let editor = cx.entity().downgrade();
        let tabs = TabBar::new("request-tabs", labels)
            .selected(TABS.iter().position(|t| *t == self.active_tab).unwrap_or(0))
            .on_select(move |ix, _, cx| {
                editor
                    .update(cx, |editor, cx| {
                        editor.active_tab = TABS[ix];
                        cx.notify();
                    })
                    .ok();
            });

        div()
            .flex()
            .flex_col()
            .size_full()
            .child(self.render_url_bar(&request, cx))
            .child(tabs)
            .child(
                div()
                    .id("request-tab-content")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_3()
                    .text_sm()
                    .child(self.render_tab_content(&request, cx)),
            )
            .when_some(self.save_error.clone(), |this, error| {
                this.child(
                    div()
                        .flex_none()
                        .px_3()
                        .py_1p5()
                        .border_t_1()
                        .border_color(theme.border)
                        .text_xs()
                        .text_color(theme.error)
                        .child(format!("Could not save: {error}")),
                )
            })
            .into_any_element()
    }
}
