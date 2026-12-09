use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{div, prelude::*, Action, Context, Entity, EventEmitter, Focusable, SharedString, Subscription, Window};

use crate::actions::{CancelRequest, SendRequest};
use crate::components::{
    KeyValueEditor, KeyValueEvent, MethodBadge, PopupMenu, Segmented, TabBar, TextInput, TextInputEvent,
};
use crate::components::text_input::{VarHint, VarLookup};
use crate::model::{
    ApiKeyIn, AuthKind, BodyKind, EditorInfo, FormPart, KeyValue, Method, OAuthGrant, Request, Script,
};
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
    Scripts,
    Docs,
}

const TABS: [Tab; 9] =
    [Tab::Params, Tab::Headers, Tab::Auth, Tab::Body, Tab::Vars, Tab::Extract, Tab::Assert, Tab::Scripts, Tab::Docs];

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
            Tab::Scripts => "Scripts",
            Tab::Docs => "Docs",
        }
    }
}

pub enum EditorEvent {
    /// The open request was edited. `dirty` is false when the edits were undone.
    Edited { id: String, dirty: bool },
    /// A curl command was pasted into the URL bar.
    PastedCurl(String),
    /// A value was entered for a `!secret` variable, for `local/secrets.yaml`.
    SetSecret { name: String, value: String },
    /// Show how the edits differ from the file on disk.
    ShowDiff,
}

/// Text inputs, one per field of the request.
struct Inputs {
    url: Entity<TextInput>,
    token: Entity<TextInput>,
    username: Entity<TextInput>,
    password: Entity<TextInput>,
    key_name: Entity<TextInput>,
    key_value: Entity<TextInput>,
    token_url: Entity<TextInput>,
    client_id: Entity<TextInput>,
    client_secret: Entity<TextInput>,
    scope: Entity<TextInput>,
    body: Entity<TextInput>,
    graphql_vars: Entity<TextInput>,
    file_path: Entity<TextInput>,
    file_type: Entity<TextInput>,
    assert: Entity<TextInput>,
    description: Entity<TextInput>,
    pre_script: Entity<TextInput>,
    post_script: Entity<TextInput>,
    pre_path: Entity<TextInput>,
    post_path: Entity<TextInput>,
}

impl Inputs {
    fn all(&self) -> [&Entity<TextInput>; 20] {
        [
            &self.url,
            &self.token,
            &self.username,
            &self.password,
            &self.key_name,
            &self.key_value,
            &self.token_url,
            &self.client_id,
            &self.client_secret,
            &self.scope,
            &self.body,
            &self.graphql_vars,
            &self.file_path,
            &self.file_type,
            &self.assert,
            &self.description,
            &self.pre_script,
            &self.post_script,
            &self.pre_path,
            &self.post_path,
        ]
    }
}

struct Tables {
    query: Entity<KeyValueEditor>,
    headers: Entity<KeyValueEditor>,
    parts: Entity<KeyValueEditor>,
    vars: Entity<KeyValueEditor>,
    extract: Entity<KeyValueEditor>,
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
    invalid: Option<(PathBuf, SharedString, bool)>,
    save_error: Option<SharedString>,
    active_tab: Tab,
    method_menu_open: bool,
    sending: bool,
    body_error: Option<SharedString>,
    /// Scripts kept in a file rather than inline, per stage.
    pre_from_file: bool,
    post_from_file: bool,
    info: EditorInfo,
    /// The version on disk, when it changed while the open request had edits.
    external: Option<Request>,
    /// One input per unset secret, to give it a value.
    secret_inputs: Vec<(String, Entity<TextInput>)>,

    inputs: Inputs,
    tables: Tables,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<EditorEvent> for RequestEditor {}

fn input(cx: &mut Context<RequestEditor>, placeholder: &str) -> Entity<TextInput> {
    let placeholder = placeholder.to_string();
    cx.new(|cx| TextInput::new(cx).placeholder(placeholder))
}

fn multiline(cx: &mut Context<RequestEditor>, placeholder: &str) -> Entity<TextInput> {
    let placeholder = placeholder.to_string();
    cx.new(|cx| TextInput::new(cx).multiline().placeholder(placeholder))
}

/// Multipart parts as table rows: a value starting with `@` is a file path.
fn parts_to_rows(parts: &[FormPart]) -> Vec<KeyValue> {
    parts
        .iter()
        .map(|part| KeyValue {
            name: part.name.clone(),
            value: if part.file { format!("@{}", part.value) } else { part.value.clone() },
            enabled: part.enabled,
        })
        .collect()
}

fn rows_to_parts(rows: &[KeyValue], previous: &[FormPart]) -> Vec<FormPart> {
    rows.iter()
        .enumerate()
        .map(|(ix, row)| {
            let (file, value) = match row.value.strip_prefix('@') {
                Some(path) => (true, path.to_string()),
                None => (false, row.value.clone()),
            };
            // Content types are not edited here; keep one set in the file.
            let content_type = previous
                .get(ix)
                .filter(|old| old.name == row.name && old.file == file)
                .map(|old| old.content_type.clone())
                .unwrap_or_default();
            FormPart { name: row.name.clone(), value, file, content_type, enabled: row.enabled }
        })
        .collect()
}

impl RequestEditor {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let inputs = Inputs {
            url: cx.new(|cx| {
                TextInput::new(cx).placeholder("https://example.com/path or /relative, or paste a curl command").intercept_paste()
            }),
            token: input(cx, "token or {{ variable }}"),
            username: input(cx, "username"),
            password: input(cx, "password"),
            key_name: input(cx, "X-API-Key"),
            key_value: input(cx, "key or {{ variable }}"),
            token_url: input(cx, "https://auth.example.com/oauth/token"),
            client_id: input(cx, "client id"),
            client_secret: input(cx, "client secret (optional)"),
            scope: input(cx, "scope (optional)"),
            body: multiline(cx, "Request body"),
            graphql_vars: multiline(cx, "{ \"id\": 1 }"),
            file_path: input(cx, "path/to/file, relative to the project"),
            file_type: input(cx, "content type (guessed from the extension when empty)"),
            assert: multiline(cx, "status == 200\nbody.id exists\nheaders.content-type contains json"),
            description: multiline(cx, "What this request does, in Markdown"),
            pre_script: multiline(cx, "// rhai: runs before sending\nrequest.headers[\"X-Time\"] = now();"),
            post_script: multiline(cx, "// rhai: runs after the response\ntest(\"ok\", response.status == 200);"),
            pre_path: input(cx, "scripts/pre.rhai, relative to .paralysis/"),
            post_path: input(cx, "scripts/post.rhai, relative to .paralysis/"),
        };
        let tables = Tables {
            query: cx.new(|cx| KeyValueEditor::new("name", "value", cx)),
            headers: cx.new(|cx| KeyValueEditor::new("Header", "value", cx)),
            parts: cx.new(|cx| KeyValueEditor::new("field", "value, or @path/to/file", cx)),
            vars: cx.new(|cx| KeyValueEditor::new("name", "value", cx)),
            extract: cx.new(|cx| KeyValueEditor::new("variable", "body.path, headers.Name, cookies.name or status", cx)),
        };

        let mut subscriptions = Vec::new();
        for input in inputs.all() {
            subscriptions.push(cx.subscribe(input, |this, input, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => this.sync_from_inputs(cx),
                // Only the URL bar intercepts pastes: a curl command becomes the request.
                TextInputEvent::Pasted(text) => {
                    if text.trim_start().starts_with("curl ") && this.draft.is_some() {
                        cx.emit(EditorEvent::PastedCurl(text.clone()));
                    } else {
                        // A URL is one line.
                        let text = text.replace(['\n', '\r'], "");
                        input.update(cx, |input, cx| input.insert(&text, cx));
                    }
                }
            }));
        }
        for table in [&tables.query, &tables.headers, &tables.parts, &tables.vars, &tables.extract] {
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
            pre_from_file: false,
            post_from_file: false,
            info: EditorInfo::default(),
            secret_inputs: Vec::new(),
            external: None,
            inputs,
            tables,
            _subscriptions: subscriptions,
        }
    }

    /// Show `request`, or the edits made to it earlier in this session, and focus the URL.
    pub fn open(&mut self, request: Request, window: &mut Window, cx: &mut Context<Self>) {
        self.show(request, cx);
        let url_focus = self.inputs.url.read(cx).focus_handle(cx);
        window.focus(&url_focus);
    }

    fn show(&mut self, request: Request, cx: &mut Context<Self>) {
        let draft = self.drafts.get(&request.id).cloned().unwrap_or_else(|| request.clone());
        self.original = Some(request);
        self.external = None;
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
        cx.notify();
    }

    /// Replace the open request with `request` as an edit (after a curl import), so
    /// the change shows as unsaved.
    pub fn replace_draft(&mut self, request: Request, cx: &mut Context<Self>) {
        if self.draft.is_none() {
            return;
        }
        self.load_inputs(&request, cx);
        self.draft = Some(request);
        self.draft_changed(cx);
    }

    /// Show why a request file could not be read, instead of editing it.
    pub fn show_invalid(&mut self, file: PathBuf, error: String, conflicted: bool, cx: &mut Context<Self>) {
        self.original = None;
        self.draft = None;
        self.external = None;
        self.method_menu_open = false;
        self.invalid = Some((file, error.into(), conflicted));
        cx.notify();
    }

    /// The file of the invalid request on screen, if one is shown.
    pub fn invalid_file(&self) -> Option<&PathBuf> {
        self.invalid.as_ref().map(|(file, ..)| file)
    }

    /// Close whatever is open, e.g. after the workspace was replaced.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.original = None;
        self.draft = None;
        self.external = None;
        self.drafts.clear();
        self.invalid = None;
        self.save_error = None;
        cx.notify();
    }

    /// The request as currently edited.
    pub fn request(&self) -> Option<&Request> {
        self.draft.as_ref()
    }

    /// The request as loaded from disk.
    pub fn original(&self) -> Option<&Request> {
        self.original.as_ref()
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
        self.external = None;
        if let Some(draft) = self.draft.as_mut().filter(|draft| draft.id == saved.id) {
            draft.file = saved.file.clone();
            self.original = Some(saved);
            self.draft_changed(cx);
        }
    }

    /// The file of the open request changed on disk. Without edits, show the new
    /// version; with edits, keep them and ask which version wins.
    pub fn changed_on_disk(&mut self, request: Request, cx: &mut Context<Self>) {
        let Some(original) = self.original.as_ref().filter(|o| o.id == request.id) else { return };
        if original.same_content(&request) {
            return;
        }
        if self.is_dirty() {
            self.external = Some(request);
            cx.notify();
        } else {
            self.drafts.remove(&request.id);
            self.show(request, cx);
        }
    }

    /// The version on disk that differs from the one being edited, if any.
    pub fn external(&self) -> Option<&Request> {
        self.external.as_ref()
    }

    /// Keep the edits; saving will overwrite the version on disk.
    fn keep_mine(&mut self, cx: &mut Context<Self>) {
        if let Some(theirs) = self.external.take() {
            if let Some(draft) = self.draft.as_mut() {
                draft.file = theirs.file.clone();
            }
            self.original = Some(theirs);
            self.draft_changed(cx);
        }
    }

    /// Drop the edits and show the version on disk.
    fn take_theirs(&mut self, cx: &mut Context<Self>) {
        if let Some(theirs) = self.external.take() {
            self.drafts.remove(&theirs.id);
            let id = theirs.id.clone();
            self.show(theirs, cx);
            cx.emit(EditorEvent::Edited { id, dirty: false });
        }
    }

    /// Requests were renamed or moved: `rename` maps an old id to its new one, or
    /// returns `None` when the id is not affected. `path` gives a new id's file.
    pub fn rekey(&mut self, rename: impl Fn(&str) -> Option<String>, path: impl Fn(&str) -> PathBuf, cx: &mut Context<Self>) {
        let retarget = |request: &mut Request| {
            if let Some(new_id) = rename(&request.id) {
                request.file = path(&new_id);
                request.id = new_id;
            }
        };
        self.drafts = std::mem::take(&mut self.drafts)
            .into_values()
            .map(|mut draft| {
                retarget(&mut draft);
                (draft.id.clone(), draft)
            })
            .collect();
        for request in [self.draft.as_mut(), self.original.as_mut(), self.external.as_mut()].into_iter().flatten() {
            retarget(request);
        }
        cx.notify();
    }

    /// Forget a request that was deleted (or a folder, with everything in it).
    pub fn forget(&mut self, id: &str, cx: &mut Context<Self>) {
        let affected = |other: &str| other == id || other.starts_with(&format!("{id}/"));
        self.drafts.retain(|draft, _| !affected(draft));
        if self.draft.as_ref().is_some_and(|d| affected(&d.id)) {
            self.original = None;
            self.draft = None;
            self.external = None;
        }
        cx.notify();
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

    pub fn set_info(&mut self, info: EditorInfo, cx: &mut Context<Self>) {
        if self.info == info {
            return;
        }
        if self.info.unset_secrets != info.unset_secrets {
            let kept = std::mem::take(&mut self.secret_inputs);
            self.secret_inputs = info
                .unset_secrets
                .iter()
                .map(|name| {
                    let input = kept
                        .iter()
                        .find(|(kept, _)| kept == name)
                        .map(|(_, input)| input.clone())
                        .unwrap_or_else(|| input(cx, "value, saved to local/secrets.yaml"));
                    (name.clone(), input)
                })
                .collect();
        }
        if self.info.vars != info.vars {
            let lookup = var_lookup(&info);
            for input in self.inputs.all() {
                input.update(cx, |input, cx| input.set_variables(Some(lookup.clone()), cx));
            }
        }
        self.info = info;
        cx.notify();
    }

    /// Open the Vars tab, where unset secrets can be given a value.
    pub fn show_vars(&mut self, cx: &mut Context<Self>) {
        self.active_tab = Tab::Vars;
        cx.notify();
    }

    fn save_secret(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some((_, input)) = self.secret_inputs.iter().find(|(n, _)| n == name) else { return };
        let value = input.read(cx).text().to_string();
        if !value.is_empty() {
            cx.emit(EditorEvent::SetSecret { name: name.to_string(), value });
        }
    }

    fn load_inputs(&mut self, request: &Request, cx: &mut Context<Self>) {
        let set = |input: &Entity<TextInput>, text: &str, cx: &mut Context<Self>| {
            input.update(cx, |input, cx| input.set_text(text.to_string(), cx));
        };
        let auth = &request.auth;
        let body = &request.body;
        let i = &self.inputs;
        set(&i.url, &request.url, cx);
        set(&i.token, &auth.token, cx);
        set(&i.username, &auth.username, cx);
        set(&i.password, &auth.password, cx);
        set(&i.key_name, &auth.key_name, cx);
        set(&i.key_value, &auth.key_value, cx);
        set(&i.token_url, &auth.oauth.token_url, cx);
        set(&i.client_id, &auth.oauth.client_id, cx);
        set(&i.client_secret, &auth.oauth.client_secret, cx);
        set(&i.scope, &auth.oauth.scope, cx);
        set(&i.body, &body.content, cx);
        set(&i.graphql_vars, &body.variables, cx);
        set(&i.file_path, &body.file, cx);
        set(&i.file_type, &body.content_type, cx);
        set(&i.assert, &request.assert.join("\n"), cx);
        set(&i.description, &request.description, cx);
        let (pre_file, pre_code, pre_path) = script_fields(&request.scripts.pre);
        let (post_file, post_code, post_path) = script_fields(&request.scripts.post);
        set(&i.pre_script, &pre_code, cx);
        set(&i.pre_path, &pre_path, cx);
        let language = crate::code::Language::for_body(body.kind);
        i.body.update(cx, |input, cx| input.set_language(language, cx));
        i.graphql_vars.update(cx, |input, cx| input.set_language(crate::code::Language::Json, cx));
        set(&i.post_script, &post_code, cx);
        set(&i.post_path, &post_path, cx);
        self.pre_from_file = pre_file;
        self.post_from_file = post_file;

        let t = &self.tables;
        t.query.update(cx, |table, cx| table.set_rows(&request.query, cx));
        t.headers.update(cx, |table, cx| table.set_rows(&request.headers, cx));
        t.parts.update(cx, |table, cx| table.set_rows(&parts_to_rows(&body.parts), cx));
        t.vars.update(cx, |table, cx| table.set_rows(&request.variables, cx));
        t.extract.update(cx, |table, cx| table.set_rows(&request.extract, cx));
    }

    /// Copy the inputs into the draft after an edit.
    fn sync_from_inputs(&mut self, cx: &mut Context<Self>) {
        let Some(mut draft) = self.draft.take() else { return };
        let text = |input: &Entity<TextInput>| input.read(cx).text().to_string();
        let i = &self.inputs;
        let url = text(&i.url);
        draft.url = url;
        draft.auth.token = text(&i.token);
        draft.auth.username = text(&i.username);
        draft.auth.password = text(&i.password);
        draft.auth.key_name = text(&i.key_name);
        draft.auth.key_value = text(&i.key_value);
        draft.auth.oauth.token_url = text(&i.token_url);
        draft.auth.oauth.client_id = text(&i.client_id);
        draft.auth.oauth.client_secret = text(&i.client_secret);
        draft.auth.oauth.scope = text(&i.scope);
        draft.body.content = text(&i.body);
        draft.body.variables = text(&i.graphql_vars);
        draft.body.file = text(&i.file_path);
        draft.body.content_type = text(&i.file_type);
        draft.assert = text(&i.assert).lines().map(str::to_string).filter(|l| !l.trim().is_empty()).collect();
        draft.description = text(&i.description);
        draft.scripts.pre = script_value(self.pre_from_file, text(&i.pre_script), text(&i.pre_path));
        draft.scripts.post = script_value(self.post_from_file, text(&i.post_script), text(&i.post_path));

        let t = &self.tables;
        draft.query = t.query.read(cx).rows(cx);
        draft.headers = t.headers.read(cx).rows(cx);
        draft.body.parts = rows_to_parts(&t.parts.read(cx).rows(cx), &draft.body.parts);
        draft.variables = t.vars.read(cx).rows(cx);
        draft.extract = t.extract.read(cx).rows(cx);
        self.draft = Some(draft);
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

    fn edit(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Request)) {
        if let Some(draft) = self.draft.as_mut() {
            change(draft);
        }
        self.draft_changed(cx);
    }

    fn set_method(&mut self, method: Method, cx: &mut Context<Self>) {
        self.method_menu_open = false;
        self.edit(cx, |draft| draft.method = method);
    }

    fn set_body_kind(&mut self, kind: BodyKind, cx: &mut Context<Self>) {
        self.body_error = None;
        let language = crate::code::Language::for_body(kind);
        self.inputs.body.update(cx, |input, cx| input.set_language(language, cx));
        self.edit(cx, |draft| draft.body.kind = kind);
    }

    fn set_auth_kind(&mut self, kind: AuthKind, cx: &mut Context<Self>) {
        self.edit(cx, |draft| draft.auth.kind = kind);
    }

    fn set_script_mode(&mut self, post: bool, from_file: bool, cx: &mut Context<Self>) {
        if post {
            self.post_from_file = from_file;
        } else {
            self.pre_from_file = from_file;
        }
        self.sync_from_inputs(cx);
    }

    fn format_body(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = self.draft.as_ref().map(|d| d.body.kind) else { return };
        let text = self.inputs.body.read(cx).text().to_string();
        let formatted = match kind {
            BodyKind::Json => serde_json::from_str::<serde_json::Value>(&text)
                .and_then(|value| serde_json::to_string_pretty(&value))
                .map_err(|err| format!("Not valid JSON: {err}")),
            BodyKind::Xml => crate::code::format_xml(&text),
            BodyKind::GraphQl => Ok(crate::code::format_graphql(&text)),
            _ => return,
        };
        match formatted {
            Ok(pretty) if pretty != text => {
                self.inputs.body.update(cx, |input, cx| input.set_text(pretty, cx));
                self.sync_from_inputs(cx);
            }
            Ok(_) => {}
            Err(err) => {
                self.body_error = Some(err.into());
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
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .font_family(theme.font_mono.clone())
                    .child(self.inputs.url.clone()),
            )
            .child(send_button)
    }

    fn render_tab_content(&self, request: &Request, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = Theme::get(cx).clone();
        let editor = cx.entity().downgrade();
        let muted = |text: &str| div().text_color(theme.text_muted).child(text.to_string());
        let labeled = |label: &str, input: &Entity<TextInput>| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_xs().text_color(theme.text_muted).child(label.to_string()))
                .child(div().font_family(theme.font_mono.clone()).child(input.clone()))
        };
        let column = || div().flex().flex_col().gap_2();
        let i = &self.inputs;
        let t = &self.tables;

        match self.active_tab {
            Tab::Params => column()
                .child(muted("Query parameters, appended to the URL. Path segments like :id use the variable id."))
                .child(t.query.clone())
                .into_any_element(),
            Tab::Headers => column()
                .child(muted(
                    "Headers from folders and config.yaml are added unless set here. Content-Type comes from the body.",
                ))
                .child(t.headers.clone())
                .into_any_element(),
            Tab::Auth => {
                let kind = request.auth.kind;
                let auth = &request.auth;
                let fields = match kind {
                    AuthKind::Inherit => muted(
                        &self
                            .info
                            .inherited_auth
                            .clone()
                            .map_or("No folder sets auth, so this sends none.".to_string(), |from| {
                                format!("Uses {from}.")
                            }),
                    )
                    .into_any_element(),
                    AuthKind::None => {
                        muted("No auth, even if a folder sets one. Set an Authorization header yourself, or pick a type.")
                            .into_any_element()
                    }
                    AuthKind::Bearer => labeled("Token", &i.token).into_any_element(),
                    AuthKind::Basic | AuthKind::Digest => column()
                        .child(labeled("Username", &i.username))
                        .child(labeled("Password", &i.password))
                        .when(kind == AuthKind::Digest, |this| {
                            this.child(muted("Answers the server's 401 challenge with a second request."))
                        })
                        .into_any_element(),
                    AuthKind::ApiKey => {
                        let pick = editor.clone();
                        column()
                            .child(labeled("Name", &i.key_name))
                            .child(labeled("Value", &i.key_value))
                            .child(
                                Segmented::new("key-in", ["Header", "Query parameter"])
                                    .selected(usize::from(auth.key_in == ApiKeyIn::Query))
                                    .on_select(move |ix, _, cx| {
                                        let place = if ix == 0 { ApiKeyIn::Header } else { ApiKeyIn::Query };
                                        pick.update(cx, |this, cx| this.edit(cx, |d| d.auth.key_in = place)).ok();
                                    }),
                            )
                            .into_any_element()
                    }
                    AuthKind::OAuth2 => {
                        let pick = editor.clone();
                        let grant = auth.oauth.grant;
                        column()
                            .child(
                                Segmented::new("grant", OAuthGrant::ALL.map(OAuthGrant::label))
                                    .selected(OAuthGrant::ALL.iter().position(|g| *g == grant).unwrap_or(0))
                                    .on_select(move |ix, _, cx| {
                                        let grant = OAuthGrant::ALL[ix];
                                        pick.update(cx, |this, cx| this.edit(cx, |d| d.auth.oauth.grant = grant)).ok();
                                    }),
                            )
                            .child(labeled("Token URL", &i.token_url))
                            .child(labeled("Client ID", &i.client_id))
                            .child(labeled("Client secret", &i.client_secret))
                            .child(labeled("Scope", &i.scope))
                            .when(grant == OAuthGrant::Password, |this| {
                                this.child(labeled("Username", &i.username)).child(labeled("Password", &i.password))
                            })
                            .child(muted("The token is fetched when needed and cached in local/state.yaml."))
                            .into_any_element()
                    }
                };
                let pick = editor.clone();
                column()
                    .gap_3()
                    .child(
                        Segmented::new("auth-kind", AuthKind::ALL.map(AuthKind::label))
                            .selected(AuthKind::ALL.iter().position(|k| *k == kind).unwrap_or(0))
                            .on_select(move |ix, _, cx| {
                                pick.update(cx, |this, cx| this.set_auth_kind(AuthKind::ALL[ix], cx)).ok();
                            }),
                    )
                    .child(fields)
                    .when(matches!(kind, AuthKind::Bearer | AuthKind::Basic | AuthKind::OAuth2), |this| {
                        this.child(muted("An Authorization header in the Headers tab takes precedence."))
                    })
                    .into_any_element()
            }
            Tab::Body => self.render_body_tab(request, cx),
            Tab::Vars => self.render_vars_tab(cx),
            Tab::Extract => column()
                .child(muted("After a 2xx response, save values as runtime variables for other requests."))
                .child(t.extract.clone())
                .into_any_element(),
            Tab::Assert => column()
                .child(muted(
                    "One check per line: <path> <op> <value>. Paths: status, time, size, body.<path>, headers.<name>, \
                     cookies.<name>. Ops: == != < <= > >= contains matches exists, not exists.",
                ))
                .child(div().font_family(theme.font_mono.clone()).child(i.assert.clone()))
                .into_any_element(),
            Tab::Scripts => {
                let stage = |title: &str, post: bool, from_file: bool, code: &Entity<TextInput>, path: &Entity<TextInput>| {
                    let pick = editor.clone();
                    column()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(div().text_color(theme.text).child(title.to_string()))
                                .child(
                                    Segmented::new(if post { "post-mode" } else { "pre-mode" }, ["Inline", "File"])
                                        .selected(usize::from(from_file))
                                        .on_select(move |ix, _, cx| {
                                            pick.update(cx, |this, cx| this.set_script_mode(post, ix == 1, cx)).ok();
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .font_family(theme.font_mono.clone())
                                .child(if from_file { path.clone() } else { code.clone() }),
                        )
                };
                column()
                    .gap_4()
                    .child(stage("Before sending", false, self.pre_from_file, &i.pre_script, &i.pre_path))
                    .child(stage("After the response", true, self.post_from_file, &i.post_script, &i.post_path))
                    .child(muted(
                        "Scripts are rhai. Pre scripts can change request.method, url, headers, query and body; post \
                         scripts read response.status, headers, body and json and call test(name, passed). Both use \
                         vars.get/vars.set, log(), and helpers such as sha256, hmac_sha256, base64_encode and uuid. \
                         Folder scripts run first.",
                    ))
                    .into_any_element()
            }
            Tab::Docs => column()
                .child(muted("A description of the request, saved as `description`."))
                .child(i.description.clone())
                .into_any_element(),
        }
    }

    fn render_body_tab(&self, request: &Request, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = Theme::get(cx).clone();
        let editor = cx.entity().downgrade();
        let muted = |text: &str| div().text_color(theme.text_muted).child(text.to_string());
        let kind = request.body.kind;
        let i = &self.inputs;
        let format_editor = editor.clone();
        let format_label = match kind {
            BodyKind::Json => Some("Format JSON"),
            BodyKind::Xml => Some("Format XML"),
            BodyKind::GraphQl => Some("Format query"),
            _ => None,
        };
        let toolbar = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                Segmented::new("body-kind", BodyKind::ALL.map(BodyKind::label))
                    .selected(BodyKind::ALL.iter().position(|k| *k == kind).unwrap_or(0))
                    .on_select(move |ix, _, cx| {
                        editor.update(cx, |this, cx| this.set_body_kind(BodyKind::ALL[ix], cx)).ok();
                    }),
            )
            .when_some(format_label, |this, label| {
                this.child(
                    div()
                        .id("format-body")
                        .text_xs()
                        .text_color(theme.text_muted)
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.text))
                        .on_click(move |_, _, cx| {
                            format_editor.update(cx, |this, cx| this.format_body(cx)).ok();
                        })
                        .child(label),
                )
            });
        let mono = |input: &Entity<TextInput>| div().font_family(theme.font_mono.clone()).child(input.clone());
        let content = match kind {
            BodyKind::None => muted("This request has no body.").into_any_element(),
            BodyKind::Multipart => div()
                .flex()
                .flex_col()
                .gap_1()
                .child(muted("Fields of a multipart/form-data body. A value starting with @ is a file, relative to the project."))
                .child(self.tables.parts.clone())
                .into_any_element(),
            BodyKind::File => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(muted("Sends the bytes of a file, relative to the project folder."))
                .child(mono(&i.file_path))
                .child(mono(&i.file_type))
                .into_any_element(),
            BodyKind::GraphQl => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_xs().text_color(theme.text_muted).child("Query"))
                .child(mono(&i.body))
                .child(div().text_xs().text_color(theme.text_muted).child("Variables (JSON)"))
                .child(mono(&i.graphql_vars))
                .into_any_element(),
            _ => div()
                .flex()
                .flex_col()
                .gap_1()
                .when(kind == BodyKind::Form, |this| this.child(muted("One name=value pair per line; encoded when sent.")))
                .child(mono(&i.body))
                .into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(toolbar)
            .child(content)
            .when_some(self.body_error.clone(), |this, error| {
                this.child(div().text_xs().text_color(theme.error).child(error))
            })
            .into_any_element()
    }

    fn render_vars_tab(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = Theme::get(cx).clone();
        let info = &self.info;
        let heading = |text: String| div().pt_2().text_xs().text_color(theme.text_muted).child(text);
        let rows = info.vars.iter().map(|var| {
            let (value, color) = match &var.value {
                Ok(_) if var.secret => ("•••".to_string(), theme.text),
                Ok(value) => (value.clone(), theme.text),
                Err(err) => (err.clone(), theme.error),
            };
            div()
                .flex()
                .gap_3()
                .py_0p5()
                .child(div().w_40().flex_none().truncate().font_family(theme.font_mono.clone()).child(var.name.clone()))
                .child(div().flex_1().min_w_0().truncate().font_family(theme.font_mono.clone()).text_color(color).child(value))
                .child(div().flex_none().text_xs().text_color(theme.text_muted).child(var.source.clone()))
        });
        let environment = info.environment.clone().map_or("no environment".to_string(), |env| format!("environment {env}"));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_color(theme.text_muted).child(
                "Variables for this request only; they override environments and folders. Use them as {{ name }}.",
            ))
            .child(self.tables.vars.clone())
            .when(!self.secret_inputs.is_empty(), |this| {
                let editor = cx.entity().downgrade();
                this.child(div().pt_2().text_color(theme.warning).child(format!(
                    "Secrets without a value in {environment}. They are saved to .paralysis/local/secrets.yaml, which is not committed."
                )))
                .children(self.secret_inputs.iter().map(|(name, input)| {
                    let editor = editor.clone();
                    let save = name.clone();
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().w_40().flex_none().truncate().font_family(theme.font_mono.clone()).child(name.clone()))
                        .child(div().flex_1().min_w_0().child(input.clone()))
                        .child(
                            div()
                                .id(SharedString::from(format!("save-secret-{name}")))
                                .flex_none()
                                .px_2()
                                .py_0p5()
                                .rounded_md()
                                .bg(theme.accent)
                                .text_color(theme.accent_text)
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    editor.update(cx, |this, cx| this.save_secret(&save, cx)).ok();
                                })
                                .child("Save"),
                        )
                }))
            })
            .child(heading(format!("Everything in scope ({environment})")))
            .when(info.vars.is_empty(), |this| this.child(div().text_color(theme.text_muted).child("No variables.")))
            .children(rows)
            .into_any_element()
    }
}

/// What hovering or coloring a `{{ variable }}` needs, from the resolved scope.
fn var_lookup(info: &EditorInfo) -> VarLookup {
    let vars: HashMap<String, VarHint> = info
        .vars
        .iter()
        .map(|var| {
            let hint = match &var.value {
                Ok(_) if var.secret => VarHint { value: "•••".into(), source: var.source.clone().into(), error: false },
                Ok(value) => VarHint { value: value.clone().into(), source: var.source.clone().into(), error: false },
                Err(err) => VarHint { value: err.clone().into(), source: var.source.clone().into(), error: true },
            };
            (var.name.clone(), hint)
        })
        .collect();
    Rc::new(move |expr: &str| {
        let expr = expr.trim();
        if let Some(hint) = vars.get(expr) {
            return Some(hint.clone());
        }
        if expr.starts_with('$') {
            return Some(VarHint { value: "generated when sent".into(), source: "built-in".into(), error: false });
        }
        if let Some(name) = expr.strip_prefix("env.") {
            return Some(match std::env::var(name) {
                Ok(value) => VarHint { value: value.into(), source: "OS environment".into(), error: false },
                Err(_) => VarHint { value: "not set".into(), source: "OS environment".into(), error: true },
            });
        }
        if let Some(rest) = expr.strip_prefix("response.") {
            return Some(VarHint {
                value: "read when sent".into(),
                source: format!("last response of {}", rest.split('.').next().unwrap_or(rest)).into(),
                error: false,
            });
        }
        None
    })
}

impl RequestEditor {
    fn render_external_banner(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .px_2()
                .py_0p5()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .cursor_pointer()
                .hover(|style| style.bg(theme.surface_hover))
                .child(label)
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1p5()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.warning.opacity(0.12))
            .text_xs()
            .child(div().flex_1().text_color(theme.text).child("This request changed on disk while you were editing it."))
            .child(button("keep-mine", "Keep mine").on_click(cx.listener(|this, _, _, cx| this.keep_mine(cx))))
            .child(button("take-theirs", "Take theirs").on_click(cx.listener(|this, _, _, cx| this.take_theirs(cx))))
            .child(button("show-diff", "Show diff").on_click(cx.listener(|_, _, _, cx| cx.emit(EditorEvent::ShowDiff))))
    }
}

fn script_fields(script: &Option<Script>) -> (bool, String, String) {
    match script {
        None => (false, String::new(), String::new()),
        Some(Script::Inline(code)) => (false, code.clone(), String::new()),
        Some(Script::File(path)) => (true, String::new(), path.clone()),
    }
}

fn script_value(from_file: bool, code: String, path: String) -> Option<Script> {
    if from_file {
        (!path.trim().is_empty()).then(|| Script::File(path.trim().to_string()))
    } else {
        (!code.trim().is_empty()).then_some(Script::Inline(code))
    }
}

impl Render for RequestEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();

        if let Some((file, error, conflicted)) = &self.invalid {
            let raw = std::fs::read_to_string(file).unwrap_or_default();
            let hint = if *conflicted {
                "Resolve the merge conflict in your editor or with git; Paralysis reloads it when the file changes."
            } else {
                "Fix the file on disk; Paralysis reloads it when the file changes."
            };
            return div()
                .id("invalid-request")
                .flex()
                .flex_col()
                .gap_2()
                .size_full()
                .p_4()
                .text_sm()
                .overflow_y_scroll()
                .child(div().text_color(theme.error).child(if *conflicted {
                    "This request file has git merge conflicts"
                } else {
                    "This request file could not be read"
                }))
                .child(div().text_color(theme.text_muted).font_family(theme.font_mono.clone()).child(file.display().to_string()))
                .child(div().font_family(theme.font_mono.clone()).child(error.clone()))
                .child(div().text_color(theme.text_muted).child(hint))
                .child(crate::code::raw_file(&theme, &raw))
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
                .child("Select a request in the sidebar, or press ⌘N for a new one")
                .into_any_element();
        };

        let count = |n: usize| if n == 0 { String::new() } else { format!(" {n}") };
        let enabled = |rows: &[KeyValue]| rows.iter().filter(|r| r.enabled && !r.name.is_empty()).count();
        let labels = TABS.map(|tab| match tab {
            Tab::Params => format!("Params{}", count(enabled(&request.query))),
            Tab::Headers => format!("Headers{}", count(enabled(&request.headers))),
            Tab::Auth if request.auth.kind.is_set() => "Auth •".to_string(),
            Tab::Body if request.body.kind != BodyKind::None => "Body •".to_string(),
            Tab::Vars => format!("Vars{}", count(enabled(&request.variables))),
            Tab::Extract => format!("Extract{}", count(enabled(&request.extract))),
            Tab::Assert => format!("Assert{}", count(request.assert.len())),
            Tab::Scripts if !request.scripts.is_empty() => "Scripts •".to_string(),
            Tab::Docs if !request.description.trim().is_empty() => "Docs •".to_string(),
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
            .when(self.external.is_some(), |this| this.child(self.render_external_banner(cx)))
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
