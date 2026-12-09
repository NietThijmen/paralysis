use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use gpui::{
    div, prelude::*, px, size, App, Bounds, Context, Entity, FocusHandle, SharedString, Subscription, Task,
    TitlebarOptions, Window, WindowBounds, WindowOptions,
};
use paralysis_history::{Entry, Outcome};
use paralysis_resolve::{Context as Resolve, PendingAuth, StoredResponses};
use paralysis_workspace::{CookieJar, State};
use tokio::task::AbortHandle;

mod files;
mod transfer;

use crate::actions::{CancelRequest, SaveRequest, SendRequest, SwitchEnvironment, WORKSPACE_CONTEXT};
use crate::diff_view::Diff;
use crate::exchange;
use crate::request_editor::{EditorEvent, RequestEditor};
use crate::model::{EditorInfo, ResolvedVar};
use crate::response_view::{Checks, ResponseEvent, ResponseState, ResponseView};
use crate::runtime::Network;
use crate::sidebar::{Sidebar, SidebarEvent};
use crate::theme::Theme;

/// The request on the network right now. Only one is in flight at a time; sending
/// another cancels it.
struct InFlight {
    generation: u64,
    request_id: SharedString,
    abort: AbortHandle,
    _task: Task<()>,
}

/// Root view of the main window: sidebar, request editor and response viewer.
pub struct Workspace {
    focus_handle: FocusHandle,
    /// Where Paralysis was started; `.paralysis/` is searched from here upwards.
    start_dir: PathBuf,
    /// The loaded workspace. `None` when no `.paralysis/` folder was found.
    project: Option<paralysis_workspace::Workspace>,
    /// `local/state.yaml`: runtime values, cached tokens, the selected environment.
    state: State,
    /// `local/cookies.yaml`.
    cookies: CookieJar,
    /// The pending git status read, and the watcher of the repository's index and HEAD.
    git_refresh: Option<gpui::Task<()>>,
    git_watcher: Option<(crate::watcher::Watcher, gpui::Task<()>)>,
    /// Why loading or creating the workspace failed, shown on the empty screen.
    load_error: Option<SharedString>,
    sidebar: Entity<Sidebar>,
    editor: Entity<RequestEditor>,
    response: Entity<ResponseView>,
    in_flight: Option<InFlight>,
    generations: u64,
    palette: Option<files::OpenPalette>,
    diff: Option<Diff>,
    /// A short message at the bottom of the window.
    notice: Option<SharedString>,
    notice_task: Option<Task<()>>,
    watcher: Option<crate::watcher::Watcher>,
    watch_task: Option<Task<()>>,
    autosave_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    fn new(start_dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sidebar = cx.new(Sidebar::new);
        let editor = cx.new(RequestEditor::new);
        let response = cx.new(ResponseView::new);

        let subscriptions = vec![
            cx.observe_window_appearance(window, |this: &mut Self, window, cx| {
                if this.state.theme.is_none() {
                    this.apply_theme(window, cx);
                }
            }),
            cx.subscribe_in(&sidebar, window, |this, _, event, window, cx| match event {
                SidebarEvent::RequestSelected(item) => this.open_request((**item).clone(), window, cx),
                SidebarEvent::InvalidSelected { id, file, error, conflicted } => {
                    let (file, error, conflicted) = (file.clone(), error.clone(), *conflicted);
                    this.editor.update(cx, |editor, cx| editor.show_invalid(file, error, conflicted, cx));
                    this.response.update(cx, |response, cx| response.show(id.clone().into(), cx));
                }
                SidebarEvent::EnvironmentChanged(environment) => {
                    this.state.environment = environment.clone();
                    this.save_state();
                    this.refresh_info(cx);
                }
                SidebarEvent::ShowSecrets => this.editor.update(cx, |editor, cx| editor.show_vars(cx)),
                SidebarEvent::Command(command) => this.command(command.clone(), window, cx),
                SidebarEvent::CollapsedChanged => {
                    this.state.collapsed = this.sidebar.read(cx).collapsed();
                    this.save_state();
                }
            }),
            cx.subscribe(&response, |this, _, event: &ResponseEvent, cx| match event {
                ResponseEvent::ClearCookies => this.clear_cookies(cx),
            }),
            cx.subscribe_in(&editor, window, |this, _, event, window, cx| match event {
                EditorEvent::Edited { id, dirty } => {
                    this.sidebar.update(cx, |sidebar, cx| sidebar.set_edited(id.clone(), *dirty, cx));
                    this.refresh_info(cx);
                    if *dirty {
                        this.schedule_autosave(cx);
                    }
                }
                EditorEvent::PastedCurl(command) => this.paste_curl(command, cx),
                EditorEvent::SetSecret { name, value } => this.set_secret(name, value.clone(), cx),
                EditorEvent::ShowDiff => this.show_diff(window, cx),
            }),
        ];

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle);

        let mut this = Self {
            focus_handle,
            start_dir,
            project: None,
            state: State::default(),
            cookies: CookieJar::default(),
            git_refresh: None,
            git_watcher: None,
            load_error: None,
            sidebar,
            editor,
            response,
            in_flight: None,
            generations: 0,
            palette: None,
            diff: None,
            notice: None,
            notice_task: None,
            watcher: None,
            watch_task: None,
            autosave_task: None,
            _subscriptions: subscriptions,
        };
        this.load(window, cx);
        this
    }

    /// Find and load `.paralysis/` from the start folder, and show it.
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.load_error = None;
        let loaded = match paralysis_workspace::find(&self.start_dir) {
            Some(dir) => paralysis_workspace::Workspace::load(&dir).map(Some),
            None => Ok(None),
        };
        let mut project = match loaded {
            Ok(project) => project,
            Err(err) => {
                self.load_error = Some(err.to_string().into());
                None
            }
        };

        self.state = State::default();
        if let Some(project) = &project {
            let (state, problem) = State::load(&project.dir);
            if let Some(problem) = problem {
                eprintln!("paralysis: {problem}");
            }
            self.state = state;
            self.cookies = CookieJar::load(&project.dir).unwrap_or_else(|err| {
                eprintln!("paralysis: {err}");
                CookieJar::default()
            });
        }
        self.apply_theme(window, cx);
        let state = &self.state;
        let (tree, environments, environment, problems) = match project.as_mut() {
            Some(project) => (
                project.tree.clone(),
                project.environments.iter().map(|env| env.name.clone()).collect(),
                state
                    .environment
                    .as_deref()
                    .and_then(|name| project.environment(name))
                    .or_else(|| project.default_environment())
                    .map(|env| env.name.clone()),
                project.problems.iter().map(|problem| problem.to_string().into()).collect(),
            ),
            None => Default::default(),
        };
        let title = match &project {
            Some(project) => format!("{} — Paralysis", project.display_name()),
            None => "Paralysis".to_string(),
        };
        window.set_window_title(&title);

        let history = project.as_ref().map(paralysis_resolve::history);
        self.response.update(cx, |response, cx| response.set_history(history, cx));
        self.project = project;
        self.sidebar.update(cx, |sidebar, cx| sidebar.set_workspace(tree, environments, environment, problems, cx));
        self.editor.update(cx, |editor, cx| editor.clear(cx));
        let collapsed = self.state.collapsed.clone();
        self.sidebar.update(cx, |sidebar, cx| sidebar.set_collapsed(collapsed, cx));
        if let Some(selected) = self.state.selected.clone() {
            self.open_id(&selected, window, cx);
        }
        self.refresh_info(cx);
        self.start_watching(window, cx);
        cx.notify();
    }

    /// Show `request` in the editor and its response. With autosave on, the request
    /// being left is saved first.
    fn open_request(&mut self, request: paralysis_workspace::Request, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.autosave {
            self.save_open(cx);
        }
        let id = request.id.clone();
        self.editor.update(cx, |editor, cx| editor.open(request, window, cx));
        self.response.update(cx, |response, cx| response.show(id.clone().into(), cx));
        self.state.selected = Some(id);
        self.save_state();
        self.refresh_info(cx);
    }

    fn environment(&self, cx: &App) -> Option<String> {
        self.sidebar.read(cx).environment().map(str::to_string)
    }

    /// Tell the editor and sidebar about variables, inherited auth and unset secrets
    /// for the open request and environment.
    fn refresh_info(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.as_ref() else { return };
        let environment = self.environment(cx);
        let env = environment.as_deref();
        let unset_secrets: Vec<String> = project.unset_secrets(env).into_iter().map(str::to_string).collect();
        self.sidebar.update(cx, |sidebar, cx| sidebar.set_unset_secrets(unset_secrets.len(), cx));
        let Some(request) = self.editor.read(cx).request().cloned() else { return };

        let scope = paralysis_vars::Scope::for_request(project, &request, env, self.state.runtime(env));
        let secrets: std::collections::HashSet<&str> = project.secret_names().into_iter().collect();
        let vars = scope
            .all()
            .into_iter()
            .map(|(name, resolved)| {
                let (value, source) = match resolved {
                    Ok(resolved) => (Ok(resolved.value), resolved.source.to_string()),
                    Err(err) => (Err(err.to_string()), String::new()),
                };
                let secret = secrets.contains(name.as_str()) || source.starts_with("local/secrets.yaml");
                ResolvedVar { name, value, source, secret }
            })
            .collect();
        let inherited_auth = match paralysis_resolve::effective_auth(project, &request) {
            (auth, Some(folder)) => {
                let file = if folder.is_empty() {
                    "requests/_folder.yaml".to_string()
                } else {
                    format!("requests/{folder}/_folder.yaml")
                };
                Some(format!("{} auth from {file}", auth.kind.label()))
            }
            _ => None,
        };
        let info = EditorInfo { environment, vars, inherited_auth, unset_secrets };
        self.editor.update(cx, |editor, cx| editor.set_info(info, cx));
    }

    /// Store a secret's value in `local/secrets.yaml`, for the selected environment.
    fn set_secret(&mut self, name: &str, value: String, cx: &mut Context<Self>) {
        let environment = self.environment(cx);
        let Some(project) = self.project.as_mut() else { return };
        project.secrets.set(environment.as_deref(), name, value);
        if let Err(err) = project.secrets.save(&project.dir) {
            self.editor.update(cx, |editor, cx| editor.set_save_error(err.to_string(), cx));
        }
        self.refresh_info(cx);
    }

    /// Create `.paralysis/` in the start folder and load it.
    fn create_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match paralysis_workspace::Workspace::init(&self.start_dir) {
            Ok(_) => self.load(window, cx),
            Err(err) => {
                self.load_error = Some(err.to_string().into());
                cx.notify();
            }
        }
    }

    fn send_request(&mut self, _: &SendRequest, _: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.editor.read(cx).request().cloned() else { return };
        self.cancel_in_flight(cx);

        let id: SharedString = item.id.clone().into();
        let Some(project) = self.project.as_ref() else { return };
        let environment = self.environment(cx);
        let history = paralysis_resolve::history(project);
        let ctx = Resolve {
            environment: environment.as_deref(),
            runtime: self.state.runtime(environment.as_deref()),
            responses: Some(Arc::new(StoredResponses(history.clone()))),
            cookies: Some(self.cookies.cookies(environment.as_deref())),
            ..Resolve::new(project, &item)
        };
        let prepared = match paralysis_resolve::prepare(&ctx) {
            Ok(prepared) => prepared,
            Err(err) => {
                let state = ResponseState::Failed { message: err.to_string().into(), elapsed: Default::default() };
                self.set_response(&id, state, cx);
                return;
            }
        };
        let cached = match &prepared.auth {
            PendingAuth::OAuth2(plan) => self.state.tokens.get(&plan.cache_key()).cloned(),
            _ => None,
        };

        let started = Instant::now();
        let sent_at = SystemTime::now();
        self.set_response(&id, ResponseState::Sending { started }, cx);
        self.editor.update(cx, |editor, cx| editor.set_sending(true, cx));

        let network = Network::get(cx);
        let client = network.client();
        let request_id = item.id.clone();
        let runtime_env = environment.clone();
        // Send, record in history and prepare the body for display, all off the UI
        // thread. A history that cannot be written does not cost the response.
        let handle = network.spawn(async move {
            let executed = paralysis_resolve::execute(&client, &prepared, cached).await;
            let checks = Checks {
                asserts: executed.asserts.clone(),
                tests: executed.report.tests.clone(),
                logs: executed.report.logs.clone(),
                script_error: executed.script_error.clone(),
            };
            let vars = executed.report.vars.clone();
            let set_cookies = executed.result.as_ref().map(paralysis_resolve::set_cookies).unwrap_or_default();
            let outcome = match executed.result {
                Ok(response) => Outcome::Response { response, body_truncated: false },
                Err(message) => Outcome::Failed { message, elapsed: started.elapsed() },
            };
            let entry = Entry { sent_at, environment, request: executed.masked, outcome };
            let recorded = match history.record(&request_id, &entry) {
                Ok(summary) => Some(summary),
                Err(err) => {
                    eprintln!("paralysis: could not record history for {request_id}: {err}");
                    None
                }
            };
            (exchange::prepare(entry), recorded, executed.new_token, checks, vars, set_cookies)
        });
        let abort = handle.abort_handle();

        self.generations += 1;
        let generation = self.generations;
        let task_id = id.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = handle.await;
            this.update(cx, |this, cx| {
                // Dropping `InFlight` drops this task, but be explicit: a result for a
                // request that was cancelled or replaced meanwhile is ignored.
                if this.in_flight.as_ref().is_none_or(|f| f.generation != generation) {
                    return;
                }
                this.in_flight = None;
                match result {
                    Ok((state, recorded, new_token, checks, vars, set_cookies)) => {
                        if !set_cookies.is_empty() {
                            paralysis_resolve::store_cookies(this.cookies.cookies_mut(runtime_env.as_deref()), &set_cookies);
                            this.save_cookies();
                        }
                        let mut changed = false;
                        if let Some((key, token)) = new_token {
                            this.state.tokens.insert(key, token);
                            changed = true;
                        }
                        // Values from extract and scripts are kept per environment.
                        for (name, value) in vars {
                            this.state.set_runtime(runtime_env.as_deref(), &name, value);
                            changed = true;
                        }
                        if changed {
                            this.save_state();
                            this.refresh_info(cx);
                        }
                        this.response.update(cx, |response, cx| {
                            response.finish(task_id.clone(), state, sent_at, recorded, checks, cx)
                        })
                    }
                    Err(join) => {
                        let state = if join.is_cancelled() {
                            ResponseState::Cancelled
                        } else {
                            let message = format!("request task failed: {join}").into();
                            ResponseState::Failed { message, elapsed: started.elapsed() }
                        };
                        this.set_response(&task_id, state, cx);
                    }
                }
                this.editor.update(cx, |editor, cx| editor.set_sending(false, cx));
            })
            .ok();
        });

        self.in_flight = Some(InFlight { generation, request_id: id, abort, _task: task });
    }

    fn save_cookies(&self) {
        if let Some(project) = &self.project {
            if let Err(err) = self.cookies.save(&project.dir) {
                eprintln!("paralysis: {err}");
            }
        }
    }

    fn clear_cookies(&mut self, cx: &mut Context<Self>) {
        let environment = self.environment(cx);
        self.cookies.clear(environment.as_deref());
        self.save_cookies();
        let message = match environment {
            Some(env) => format!("Cleared the saved cookies of {env}."),
            None => "Cleared the saved cookies.".to_string(),
        };
        self.notify(&message, cx);
    }

    fn save_state(&self) {
        if let Some(project) = &self.project {
            if let Err(err) = self.state.save(&project.dir) {
                eprintln!("paralysis: {err}");
            }
        }
    }

    fn cancel_request(&mut self, _: &CancelRequest, _: &mut Window, cx: &mut Context<Self>) {
        self.cancel_in_flight(cx);
    }

    fn cancel_in_flight(&mut self, cx: &mut Context<Self>) {
        if let Some(in_flight) = self.in_flight.take() {
            in_flight.abort.abort();
            self.set_response(&in_flight.request_id, ResponseState::Cancelled, cx);
            self.editor.update(cx, |editor, cx| editor.set_sending(false, cx));
        }
    }

    fn set_response(&mut self, id: &SharedString, state: ResponseState, cx: &mut Context<Self>) {
        self.response.update(cx, |response, cx| response.set_state(id.clone(), state, cx));
    }

    fn save_request(&mut self, _: &SaveRequest, _: &mut Window, cx: &mut Context<Self>) {
        self.save_open(cx);
    }

    /// Save the open request when it has edits.
    fn save_open(&mut self, cx: &mut Context<Self>) {
        self.autosave_task = None;
        let Some(project) = self.project.as_mut() else { return };
        let editor = self.editor.read(cx);
        let Some(draft) = editor.request().cloned().filter(|_| editor.is_dirty()) else { return };
        // `save_request` updates the project's tree; the sidebar has its own copy.
        match project.save_request(&draft) {
            Ok(saved) => {
                self.sidebar.update(cx, |sidebar, cx| sidebar.update_request(&saved, cx));
                self.editor.update(cx, |editor, cx| editor.mark_saved(saved, cx));
            }
            Err(err) => self.editor.update(cx, |editor, cx| editor.set_save_error(err.to_string(), cx)),
        }
    }

    fn switch_environment(&mut self, _: &SwitchEnvironment, _: &mut Window, cx: &mut Context<Self>) {
        self.sidebar.update(cx, |sidebar, cx| sidebar.toggle_environment_menu(cx));
    }

    /// Shown instead of the panes when there is no `.paralysis/` folder.
    fn render_no_workspace(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .size_full()
            .text_sm()
            .child(div().text_color(theme.text).child("No .paralysis/ folder found"))
            .child(
                div()
                    .text_color(theme.text_muted)
                    .child(format!("Looked in {} and every folder above it.", self.start_dir.display())),
            )
            .child(
                div()
                    .id("create-workspace")
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(theme.accent)
                    .text_color(theme.accent_text)
                    .cursor_pointer()
                    .hover(|style| style.opacity(0.9))
                    .on_click(cx.listener(|this, _, window, cx| this.create_workspace(window, cx)))
                    .child(format!("Create .paralysis/ in {}", self.start_dir.display())),
            )
            .when_some(self.load_error.clone(), |this, error| {
                this.child(div().text_color(theme.error).child(error))
            })
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        let overlays = self.render_overlays(cx);
        let notice = self.render_notice(cx);
        let root = div()
            .key_context(WORKSPACE_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(theme.background)
            .text_color(theme.text);
        if self.project.is_none() {
            return root.child(self.render_no_workspace(cx)).into_any_element();
        }

        root.on_action(cx.listener(Self::send_request))
            .on_action(cx.listener(Self::cancel_request))
            .on_action(cx.listener(Self::save_request))
            .on_action(cx.listener(Self::new_request))
            .on_action(cx.listener(Self::jump_to_request))
            .on_action(cx.listener(Self::switch_environment))
            .on_action(cx.listener(Self::new_folder))
            .on_action(cx.listener(Self::toggle_autosave))
            .on_action(cx.listener(Self::focus_filter))
            .on_action(cx.listener(Self::close_overlay))
            .on_action(cx.listener(Self::copy_as_curl))
            .on_action(cx.listener(Self::copy_as_curl_raw))
            .on_action(cx.listener(Self::import_document))
            .on_action(cx.listener(Self::command_palette))
            .on_action(cx.listener(|this, _: &crate::actions::ThemeDark, window, cx| this.set_theme(Some("dark"), window, cx)))
            .on_action(cx.listener(|this, _: &crate::actions::ThemeLight, window, cx| this.set_theme(Some("light"), window, cx)))
            .on_action(cx.listener(|this, _: &crate::actions::ThemeSystem, window, cx| this.set_theme(None, window, cx)))
            .relative()
            .flex()
            .child(
                div()
                    .flex_none()
                    .w(px(260.))
                    .h_full()
                    .border_r_1()
                    .border_color(theme.border)
                    .child(self.sidebar.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .border_r_1()
                    .border_color(theme.border)
                    .child(self.editor.clone()),
            )
            .child(div().flex_1().min_w_0().h_full().child(self.response.clone()))
            .children(notice)
            .children(overlays)
            .into_any_element()
    }
}

pub(crate) fn open_main_window(start_dir: PathBuf, cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Paralysis".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| Workspace::new(start_dir, window, cx)),
    )
    .expect("failed to open the main window");
}
