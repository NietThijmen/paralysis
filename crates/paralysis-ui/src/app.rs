use std::path::PathBuf;
use std::time::{Instant, SystemTime};

use gpui::{
    div, prelude::*, px, size, App, Bounds, Context, Entity, FocusHandle, SharedString, Subscription, Task,
    TitlebarOptions, Window, WindowBounds, WindowOptions,
};
use paralysis_history::{Entry, History, Outcome};
use tokio::task::AbortHandle;

use crate::actions::{
    CancelRequest, JumpToRequest, NewRequest, SaveRequest, SendRequest, SwitchEnvironment, WORKSPACE_CONTEXT,
};
use crate::exchange;
use crate::model;
use crate::request_editor::{EditorEvent, RequestEditor};
use crate::response_view::{ResponseState, ResponseView};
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
    /// The loaded workspace, without its tree (the sidebar owns that). `None` when no
    /// `.paralysis/` folder was found.
    project: Option<paralysis_workspace::Workspace>,
    /// Why loading or creating the workspace failed, shown on the empty screen.
    load_error: Option<SharedString>,
    sidebar: Entity<Sidebar>,
    editor: Entity<RequestEditor>,
    response: Entity<ResponseView>,
    in_flight: Option<InFlight>,
    generations: u64,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    fn new(start_dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sidebar = cx.new(Sidebar::new);
        let editor = cx.new(RequestEditor::new);
        let response = cx.new(ResponseView::new);

        let subscriptions = vec![
            cx.subscribe_in(&sidebar, window, |this, _, event, window, cx| match event {
                SidebarEvent::RequestSelected(item) => {
                    this.editor.update(cx, |editor, cx| editor.open((**item).clone(), window, cx));
                    this.response.update(cx, |response, cx| response.show(item.id.clone().into(), cx));
                }
                SidebarEvent::InvalidSelected { id, file, error } => {
                    this.editor.update(cx, |editor, cx| editor.show_invalid(file.clone(), error.clone(), cx));
                    this.response.update(cx, |response, cx| response.show(id.clone().into(), cx));
                }
            }),
            cx.subscribe(&editor, |this, _, event, cx| match event {
                EditorEvent::Edited { id, dirty } => {
                    this.sidebar.update(cx, |sidebar, cx| sidebar.set_edited(id.clone(), *dirty, cx));
                }
            }),
        ];

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle);

        let mut this = Self {
            focus_handle,
            start_dir,
            project: None,
            load_error: None,
            sidebar,
            editor,
            response,
            in_flight: None,
            generations: 0,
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

        let (tree, environments, environment, problems) = match project.as_mut() {
            Some(project) => (
                std::mem::take(&mut project.tree),
                project.environments.iter().map(|env| env.name.clone()).collect(),
                project.default_environment().map(|env| env.name.clone()),
                project.problems.iter().map(|problem| problem.to_string().into()).collect(),
            ),
            None => Default::default(),
        };
        let title = match &project {
            Some(project) => format!("{} — Paralysis", project.display_name()),
            None => "Paralysis".to_string(),
        };
        window.set_window_title(&title);

        let history = project.as_ref().map(|project| History::new(&project.dir));
        self.response.update(cx, |response, cx| response.set_history(history, cx));
        self.project = project;
        self.sidebar.update(cx, |sidebar, cx| sidebar.set_workspace(tree, environments, environment, problems, cx));
        self.editor.update(cx, |editor, cx| editor.clear(cx));
        cx.notify();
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
        let defaults = self.project.as_ref().map(|p| p.config.defaults.clone()).unwrap_or_default();
        let request = match model::to_http(&item, &defaults) {
            Ok(request) => request,
            Err(message) => {
                self.set_response(&id, ResponseState::Failed { message: message.into(), elapsed: Default::default() }, cx);
                return;
            }
        };

        let started = Instant::now();
        let sent_at = SystemTime::now();
        self.set_response(&id, ResponseState::Sending { started }, cx);
        self.editor.update(cx, |editor, cx| editor.set_sending(true, cx));

        let history = self.project.as_ref().map(|project| History::new(&project.dir));
        let environment = self.sidebar.read(cx).environment().map(str::to_string);
        let network = Network::get(cx);
        let client = network.client();
        let request_id = item.id.clone();
        // Send, record in history and prepare the body for display, all off the UI
        // thread. A history that cannot be written does not cost the response.
        let handle = network.spawn(async move {
            let outcome = match client.send(&request).await {
                Ok(response) => Outcome::Response { response, body_truncated: false },
                Err(err) => Outcome::Failed { message: err.to_string(), elapsed: started.elapsed() },
            };
            let entry = Entry { sent_at, environment, request, outcome };
            let recorded = history.and_then(|history| match history.record(&request_id, &entry) {
                Ok(summary) => Some(summary),
                Err(err) => {
                    eprintln!("paralysis: could not record history for {request_id}: {err}");
                    None
                }
            });
            (exchange::prepare(entry), recorded)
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
                    Ok((state, recorded)) => this.response.update(cx, |response, cx| {
                        response.finish(task_id.clone(), state, sent_at, recorded, cx)
                    }),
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
        let Some(project) = self.project.as_mut() else { return };
        let editor = self.editor.read(cx);
        let Some(draft) = editor.request().cloned().filter(|_| editor.is_dirty()) else { return };
        // `save_request` updates the project's tree; it is empty here (the sidebar
        // holds the tree), so the sidebar is updated separately.
        match project.save_request(&draft) {
            Ok(saved) => {
                self.sidebar.update(cx, |sidebar, cx| sidebar.update_request(&saved, cx));
                self.editor.update(cx, |editor, cx| editor.mark_saved(saved, cx));
            }
            Err(err) => self.editor.update(cx, |editor, cx| editor.set_save_error(err.to_string(), cx)),
        }
    }

    fn new_request(&mut self, _: &NewRequest, _: &mut Window, _: &mut Context<Self>) {}
    fn jump_to_request(&mut self, _: &JumpToRequest, _: &mut Window, _: &mut Context<Self>) {}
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
