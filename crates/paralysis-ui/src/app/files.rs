//! File management from the sidebar and palettes, the file watcher, autosave, and
//! the overlays (palette, diff) of the main window.

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::StreamExt;
use gpui::{div, hsla, prelude::*, px, Context, Entity, Focusable, MouseButton, SharedString, Window};
use paralysis_workspace::ops::split_id;
use paralysis_workspace::TreeNode;

use super::Workspace;
use crate::actions::{CloseOverlay, CommandPalette, FocusFilter, JumpToRequest, NewFolder, NewRequest, ToggleAutosave};
use crate::diff_view::{self, Diff};
use crate::palette::{Palette, PaletteEvent, PaletteItem};
use crate::sidebar::SidebarCommand;
use crate::theme::Theme;
use crate::watcher;

/// What an open palette is for.
pub(super) enum Purpose {
    Jump(Vec<String>),
    NewRequest { folder: String },
    NewFolder { parent: String },
    Rename { id: String },
    Delete { id: String },
    Import { folder: String },
    Command(Vec<Box<dyn gpui::Action>>),
}

pub(super) struct OpenPalette {
    palette: Entity<Palette>,
    purpose: Purpose,
    /// A theme is shown that is not the saved one, while a command is highlighted.
    previewing: bool,
    _subscription: gpui::Subscription,
}

fn folder_label(folder: &str) -> String {
    if folder.is_empty() { "requests/".to_string() } else { format!("requests/{folder}/") }
}

impl Workspace {
    // ---- Palettes ----------------------------------------------------------------------

    fn open_palette(
        &mut self,
        purpose: Purpose,
        build: impl FnOnce(&mut Context<Palette>) -> Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let palette = cx.new(build);
        let subscription = cx.subscribe_in(&palette, window, |this, _, event: &PaletteEvent, window, cx| {
            this.palette_event(event, window, cx)
        });
        palette.read(cx).focus(window, cx);
        self.palette = Some(OpenPalette { palette, purpose, previewing: false, _subscription: subscription });
        cx.notify();
    }

    pub(super) fn close_overlay(&mut self, _: &CloseOverlay, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_overlays(window, cx);
    }

    fn dismiss_overlays(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let palette = self.palette.take();
        if palette.as_ref().is_some_and(|open| open.previewing) {
            self.apply_theme(window, cx);
        }
        if palette.is_some() || self.diff.take().is_some() {
            window.focus(&self.focus_handle);
            cx.notify();
        }
    }

    fn palette_event(&mut self, event: &PaletteEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let PaletteEvent::Highlighted(ix) = event {
            return self.preview_command(*ix, window, cx);
        }
        let Some(open) = self.palette.as_ref() else { return };
        let result = match (event, &open.purpose) {
            (PaletteEvent::Dismissed, _) => Ok(()),
            (PaletteEvent::Picked(ix), Purpose::Command(actions)) => {
                let action = actions[*ix].boxed_clone();
                self.dismiss_overlays(window, cx);
                window.focus(&self.focus_handle);
                window.dispatch_action(action, cx);
                return;
            }
            (PaletteEvent::Picked(ix), Purpose::Jump(ids)) => {
                let id = ids[*ix].clone();
                self.dismiss_overlays(window, cx);
                self.open_id(&id, window, cx);
                return;
            }
            (PaletteEvent::Submitted(name), Purpose::NewRequest { folder }) => {
                let folder = folder.clone();
                self.create_request(&folder, name, window, cx)
            }
            (PaletteEvent::Submitted(name), Purpose::NewFolder { parent }) => {
                let parent = parent.clone();
                self.create_folder(&parent, name, cx)
            }
            (PaletteEvent::Submitted(name), Purpose::Rename { id }) => {
                let id = id.clone();
                self.relocate(&id, |project| project.rename(&id, name), window, cx)
            }
            (PaletteEvent::Confirmed, Purpose::Delete { id }) => {
                let id = id.clone();
                self.delete(&id, cx)
            }
            (PaletteEvent::Submitted(source), Purpose::Import { folder }) => {
                let folder = folder.clone();
                self.start_import(source.trim(), &folder, None, cx)
            }
            _ => return,
        };
        match result {
            Ok(()) => {
                // The action may have focused something (a new request's URL); only
                // take focus back when it is still in the palette.
                if let Some(open) = self.palette.take() {
                    if open.palette.read(cx).focus_handle(cx).contains_focused(window, cx)
                        || open.palette.read(cx).input_focused(window, cx)
                    {
                        window.focus(&self.focus_handle);
                    }
                }
                cx.notify();
            }
            Err(err) => {
                if let Some(open) = &self.palette {
                    open.palette.update(cx, |palette, cx| palette.set_error(err, cx));
                }
            }
        }
    }

    /// Show the theme a highlighted "Theme: …" command would pick, as VS Code does, and
    /// go back to the saved theme when something else is highlighted.
    fn preview_command(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.palette.as_mut() else { return };
        let Purpose::Command(actions) = &open.purpose else { return };
        let theme = actions.get(ix).and_then(|action| action.as_any().downcast_ref::<crate::actions::SetTheme>());
        match theme {
            Some(theme) => {
                open.previewing = true;
                cx.set_global(Theme::choose(theme.id, window.appearance()));
                cx.refresh_windows();
            }
            None if open.previewing => {
                open.previewing = false;
                self.apply_theme(window, cx);
            }
            None => {}
        }
    }

    pub(super) fn command_palette(&mut self, _: &CommandPalette, window: &mut Window, cx: &mut Context<Self>) {
        let commands = crate::actions::commands();
        let items = commands.iter().map(|(label, keys, _)| PaletteItem::new(label.to_string()).hint(keys.to_string())).collect();
        let actions = commands.into_iter().map(|(_, _, action)| action).collect();
        self.open_palette(Purpose::Command(actions), |cx| Palette::list("Commands", "Type a command", items, cx), window, cx);
    }

    pub(super) fn set_theme(&mut self, theme: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        self.state.theme = theme.map(str::to_string);
        self.save_state();
        self.apply_theme(window, cx);
    }

    /// Use the theme `state.yaml` asks for, or the system's appearance.
    pub(super) fn apply_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let theme = crate::theme::Theme::choose(self.state.theme.as_deref(), window.appearance());
        cx.set_global(theme);
        cx.refresh_windows();
    }

    pub(super) fn jump_to_request(&mut self, _: &JumpToRequest, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.as_ref() else { return };
        let requests = TreeNode::requests(&project.tree);
        let ids = requests.iter().map(|r| r.id.clone()).collect();
        let items = requests
            .iter()
            .map(|r| PaletteItem::new(r.name.clone()).detail(r.id.clone()).hint(r.method.as_str().to_string()))
            .collect();
        self.open_palette(
            Purpose::Jump(ids),
            |cx| Palette::list("Jump to request", "Type a name, path or folder", items, cx),
            window,
            cx,
        );
    }

    pub(super) fn new_request(&mut self, _: &NewRequest, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.sidebar.read(cx).current_folder();
        self.command(SidebarCommand::NewRequest { folder }, window, cx);
    }

    pub(super) fn new_folder(&mut self, _: &NewFolder, window: &mut Window, cx: &mut Context<Self>) {
        let parent = self.sidebar.read(cx).current_folder();
        self.command(SidebarCommand::NewFolder { parent }, window, cx);
    }

    pub(super) fn focus_filter(&mut self, _: &FocusFilter, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.sidebar.read(cx).filter_input().read(cx).focus_handle(cx);
        window.focus(&handle);
    }

    pub(super) fn toggle_autosave(&mut self, _: &ToggleAutosave, _: &mut Window, cx: &mut Context<Self>) {
        self.state.autosave = !self.state.autosave;
        self.save_state();
        let message = if self.state.autosave { "Autosave is on" } else { "Autosave is off" };
        self.notify(message, cx);
        if self.state.autosave {
            self.save_open(cx);
        }
    }

    // ---- Sidebar commands ----------------------------------------------------------------

    pub(super) fn command(&mut self, command: SidebarCommand, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.is_none() {
            return;
        }
        match command {
            SidebarCommand::NewRequest { folder } => {
                let title = format!("New request in {}", folder_label(&folder));
                self.open_palette(
                    Purpose::NewRequest { folder },
                    |cx| Palette::prompt(&title, "new-request", cx),
                    window,
                    cx,
                );
            }
            SidebarCommand::NewFolder { parent } => {
                let title = format!("New folder in {}", folder_label(&parent));
                self.open_palette(Purpose::NewFolder { parent }, |cx| Palette::prompt(&title, "new-folder", cx), window, cx);
            }
            SidebarCommand::Rename { id } => {
                let (_, stem) = split_id(&id);
                let (title, stem) = (format!("Rename {id} (the file name; `name:` in the file stays)"), stem.to_string());
                self.open_palette(Purpose::Rename { id }, |cx| Palette::prompt(&title, &stem, cx), window, cx);
            }
            SidebarCommand::Delete { id } => {
                let is_folder = self
                    .project
                    .as_ref()
                    .is_some_and(|p| matches!(TreeNode::find(&p.tree, &id), Some(TreeNode::Folder { .. })));
                let message = if is_folder {
                    format!("Delete the folder {id} with every request in it, and their history? Git can bring back committed files.")
                } else {
                    format!("Delete {id} and its history? Git can bring back a committed file.")
                };
                self.open_palette(
                    Purpose::Delete { id: id.clone() },
                    |cx| Palette::confirm(&format!("Delete {id}"), &message, "Delete", cx),
                    window,
                    cx,
                );
            }
            SidebarCommand::Duplicate { id } => {
                let result = self.project.as_mut().map(|p| p.duplicate(&id)).transpose();
                match result {
                    Ok(Some(copy)) => {
                        self.sync_tree(cx);
                        self.open_id(&copy.id, window, cx);
                    }
                    Ok(None) => {}
                    Err(err) => self.notify(&err.to_string(), cx),
                }
            }
            SidebarCommand::Import { folder } => {
                let title = format!("Import into {} from an OpenAPI or Insomnia file, or a URL", folder_label(&folder));
                self.open_palette(Purpose::Import { folder }, |cx| Palette::prompt(&title, "", cx), window, cx);
            }
            SidebarCommand::Reimport { id } => {
                let source = self.project.as_ref().and_then(|p| match TreeNode::find(&p.tree, &id) {
                    Some(TreeNode::Folder { settings, .. }) => settings.source.clone(),
                    _ => None,
                });
                let Some((_, source)) = source.as_deref().and_then(paralysis_import::parse_source) else { return };
                let (parent, _) = split_id(&id);
                let (source, parent) = (source.to_string(), parent.to_string());
                if let Err(err) = self.start_import(&source, &parent, Some(id.clone()), cx) {
                    self.notify(&err, cx);
                }
            }
            SidebarCommand::Move { id, to } => {
                if split_id(&id).0 == to {
                    return;
                }
                if let Err(err) = self.relocate(&id, |project| project.move_to(&id, &to), window, cx) {
                    self.notify(&err, cx);
                }
            }
        }
    }

    fn create_request(&mut self, folder: &str, name: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let project = self.project.as_mut().ok_or("No workspace")?;
        let request = project.create_request(folder, name).map_err(|err| err.to_string())?;
        self.sync_tree(cx);
        self.open_id(&request.id, window, cx);
        Ok(())
    }

    fn create_folder(&mut self, parent: &str, name: &str, cx: &mut Context<Self>) -> Result<(), String> {
        let project = self.project.as_mut().ok_or("No workspace")?;
        let id = project.create_folder(parent, name).map_err(|err| err.to_string())?;
        self.sync_tree(cx);
        self.sidebar.update(cx, |sidebar, cx| sidebar.reveal(&id, cx));
        Ok(())
    }

    /// Rename or move `id` with `op`, and follow it in the editor and sidebar.
    fn relocate(
        &mut self,
        id: &str,
        op: impl FnOnce(&mut paralysis_workspace::Workspace) -> Result<String, paralysis_workspace::Error>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let project = self.project.as_mut().ok_or("No workspace")?;
        let new_id = op(project).map_err(|err| err.to_string())?;
        if new_id == id {
            return Ok(());
        }
        let old = id.to_string();
        let rename = {
            let (old, new_id) = (old.clone(), new_id.clone());
            move |other: &str| {
                if other == old {
                    Some(new_id.clone())
                } else {
                    other.strip_prefix(&format!("{old}/")).map(|rest| format!("{new_id}/{rest}"))
                }
            }
        };
        let project = self.project.as_ref().expect("checked above");
        self.editor.update(cx, |editor, cx| editor.rekey(&rename, |new| project.request_path(new), cx));
        if let Some(selected) = self.state.selected.clone() {
            if let Some(new) = rename(&selected) {
                self.state.selected = Some(new);
                self.save_state();
            }
        }
        self.sync_tree(cx);
        let open = self.editor.read(cx).request().map(|r| r.id.clone());
        let reveal = open.filter(|open| rename(open).is_none() && (*open == new_id || open.starts_with(&format!("{new_id}/"))));
        self.sidebar.update(cx, |sidebar, cx| sidebar.reveal(reveal.as_deref().unwrap_or(&new_id), cx));
        Ok(())
    }

    fn delete(&mut self, id: &str, cx: &mut Context<Self>) -> Result<(), String> {
        let project = self.project.as_mut().ok_or("No workspace")?;
        project.delete(id).map_err(|err| err.to_string())?;
        self.editor.update(cx, |editor, cx| editor.forget(id, cx));
        self.sync_tree(cx);
        Ok(())
    }

    /// Open request `id` from the tree, and select it in the sidebar.
    pub(super) fn open_id(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.as_ref() else { return };
        match TreeNode::find(&project.tree, id) {
            Some(TreeNode::Request(request)) => {
                let request = request.clone();
                self.sidebar.update(cx, |sidebar, cx| sidebar.reveal(id, cx));
                self.open_request(request, window, cx);
            }
            Some(TreeNode::Invalid { file, error, conflicted, .. }) => {
                let (file, error, conflicted) = (file.clone(), error.clone(), *conflicted);
                self.sidebar.update(cx, |sidebar, cx| sidebar.reveal(id, cx));
                self.editor.update(cx, |editor, cx| editor.show_invalid(file, error, conflicted, cx));
                self.response.update(cx, |response, cx| response.show(id.to_string().into(), cx));
            }
            _ => {}
        }
    }

    /// Give the sidebar the project's tree as it is now.
    pub(super) fn sync_tree(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.as_ref() else { return };
        let tree = project.tree.clone();
        let problems = project.problems.iter().map(|problem| problem.to_string().into()).collect();
        self.sidebar.update(cx, |sidebar, cx| sidebar.set_tree(tree, problems, cx));
        self.refresh_info(cx);
        self.refresh_git(cx);
    }

    /// Read the git status of the request files off the UI thread and show it. The
    /// first time a repository is found, start following its index and HEAD.
    pub(super) fn refresh_git(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.project.as_ref().map(|p| p.dir.clone()) else { return };
        self.git_refresh = Some(cx.spawn(async move |this, cx| {
            let status = cx.background_spawn(async move { paralysis_git::status(&dir) }).await;
            this.update(cx, |this, cx| {
                let status = status.unwrap_or_else(|err| {
                    eprintln!("paralysis: git status: {err}");
                    None
                });
                if this.git_watcher.is_none() {
                    if let Some(git_dir) = status.as_ref().map(|s| s.git_dir.clone()) {
                        this.watch_git(&git_dir, cx);
                    }
                }
                this.sidebar.update(cx, |sidebar, cx| sidebar.set_git(status, cx));
            })
            .ok();
        }));
    }

    fn watch_git(&mut self, git_dir: &Path, cx: &mut Context<Self>) {
        let (watcher, mut changes) = match watcher::watch_git(git_dir) {
            Ok(watching) => watching,
            Err(err) => {
                eprintln!("paralysis: not watching git: {err}");
                return;
            }
        };
        self.git_watcher = Some((watcher, cx.spawn(async move |this, cx| {
            while changes.next().await.is_some() {
                if this.update(cx, |this, cx| this.refresh_git(cx)).is_err() {
                    break;
                }
            }
        })));
    }

    /// Show a short message at the bottom of the window for a few seconds.
    pub(super) fn notify(&mut self, message: &str, cx: &mut Context<Self>) {
        self.notice = Some(message.to_string().into());
        self.notice_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            this.update(cx, |this, cx| {
                this.notice = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    // ---- Watching and autosave -----------------------------------------------------------

    /// Watch the loaded workspace for changes made outside the app.
    pub(super) fn start_watching(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.watcher = None;
        self.watch_task = None;
        self.git_watcher = None;
        self.refresh_git(cx);
        let Some(project) = self.project.as_ref() else { return };
        let (watcher, mut changes) = match watcher::watch(&project.dir) {
            Ok(watching) => watching,
            Err(err) => {
                eprintln!("paralysis: not watching for changes: {err}");
                return;
            }
        };
        self.watcher = Some(watcher);
        self.watch_task = Some(cx.spawn_in(window, async move |this, cx| {
            while let Some(paths) = changes.next().await {
                let alive = this.update_in(cx, |this, window, cx| this.changed_on_disk(paths, window, cx)).is_ok();
                if !alive {
                    break;
                }
            }
        }));
    }

    /// Files in `.paralysis/` changed outside the app: reload and update what is shown.
    fn changed_on_disk(&mut self, _paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.as_mut() else { return };
        if let Err(err) = project.reload() {
            self.notify(&format!("Could not reload: {err}"), cx);
            return;
        }
        let environments: Vec<String> = project.environments.iter().map(|env| env.name.clone()).collect();
        let current = self.sidebar.read(cx).environment().map(str::to_string);
        let environment = current
            .filter(|name| environments.contains(name))
            .or_else(|| project.default_environment().map(|env| env.name.clone()));
        let tree = project.tree.clone();
        let problems = project.problems.iter().map(|problem| problem.to_string().into()).collect();
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.set_workspace(tree, environments, environment, problems, cx));
        self.refresh_git(cx);

        // The open request: show the new version, or ask when there are edits.
        let editor = self.editor.read(cx);
        let open_id = editor.original().map(|r| r.id.clone());
        let dirty = editor.is_dirty();
        let invalid_file = editor.invalid_file().cloned();
        let project = self.project.as_ref().expect("checked above");
        if let Some(id) = open_id {
            match TreeNode::find(&project.tree, &id) {
                Some(TreeNode::Request(request)) => {
                    let request = request.clone();
                    self.editor.update(cx, |editor, cx| editor.changed_on_disk(request, cx));
                }
                Some(TreeNode::Invalid { .. }) | None if !dirty => {
                    self.editor.update(cx, |editor, cx| editor.forget(&id, cx));
                    self.open_id(&id, window, cx);
                }
                _ => {}
            }
        } else if let Some(file) = invalid_file {
            // A broken file that was fixed (or is still broken: show the new error).
            let id = TreeNode::requests(&project.tree)
                .into_iter()
                .find(|r| r.file == file)
                .map(|r| r.id.clone())
                .or_else(|| invalid_id(&project.tree, &file));
            if let Some(id) = id {
                self.open_id(&id, window, cx);
            }
        }
        self.refresh_info(cx);
    }

    /// After an edit: save it shortly when autosave is on.
    pub(super) fn schedule_autosave(&mut self, cx: &mut Context<Self>) {
        if !self.state.autosave {
            return;
        }
        self.autosave_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(800)).await;
            this.update(cx, |this, cx| this.save_open(cx)).ok();
        }));
    }

    pub(super) fn show_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.as_ref() else { return };
        let editor = self.editor.read(cx);
        let Some(draft) = editor.request().cloned() else { return };
        let file = editor.external().or(editor.original()).map(|r| r.file.clone()).unwrap_or_else(|| draft.file.clone());
        let theirs = std::fs::read_to_string(&file).unwrap_or_default();
        let mine = match project.render_request(&draft) {
            Ok(text) => text,
            Err(err) => return self.notify(&err.to_string(), cx),
        };
        self.diff = Some(Diff::new(&format!("{} — your edits against the file", draft.id), "on disk", &theirs, "your edits", &mine));
        window.focus(&self.focus_handle);
        cx.notify();
    }

    // ---- Overlays ------------------------------------------------------------------------

    pub(super) fn render_overlays(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let theme = Theme::get(cx).clone();
        let content = if let Some(open) = &self.palette {
            open.palette.clone().into_any_element()
        } else if let Some(diff) = &self.diff {
            div()
                .id("diff-overlay")
                .w(px(900.))
                .max_w(gpui::relative(0.9))
                .max_h(gpui::relative(0.8))
                .flex()
                .flex_col()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(theme.surface)
                .shadow_lg()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .px_3()
                        .py_2()
                        .border_b_1()
                        .border_color(theme.border)
                        .text_sm()
                        .child(diff.title.clone())
                        .child(
                            div()
                                .id("close-diff")
                                .text_color(theme.text_muted)
                                .cursor_pointer()
                                .hover(|style| style.text_color(theme.text))
                                .on_click(cx.listener(|this, _, window, cx| this.dismiss_overlays(window, cx)))
                                .child("Close (esc)"),
                        ),
                )
                .child(div().id("diff-lines").flex_1().min_h_0().overflow_y_scroll().p_3().child(diff_view::render(&theme, diff)))
                .into_any_element()
        } else {
            return None;
        };
        Some(
            div()
                .id("overlay")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .justify_center()
                .items_start()
                .pt(px(72.))
                .bg(hsla(0., 0., 0., 0.35))
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.dismiss_overlays(window, cx)))
                .child(content)
                .into_any_element(),
        )
    }

    pub(super) fn render_notice(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let theme = Theme::get(cx).clone();
        let notice: SharedString = self.notice.clone()?;
        Some(
            div()
                .absolute()
                .bottom(px(16.))
                .left_0()
                .w_full()
                .flex()
                .justify_center()
                .child(
                    div()
                        .px_3()
                        .py_1p5()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.surface)
                        .shadow_md()
                        .text_sm()
                        .text_color(theme.text)
                        .child(notice),
                )
                .into_any_element(),
        )
    }
}

fn invalid_id(nodes: &[TreeNode], file: &PathBuf) -> Option<String> {
    nodes.iter().find_map(|node| match node {
        TreeNode::Invalid { id, file: f, .. } if f == file => Some(id.clone()),
        TreeNode::Folder { children, .. } => invalid_id(children, file),
        _ => None,
    })
}
