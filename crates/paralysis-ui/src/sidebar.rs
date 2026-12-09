use std::collections::HashSet;
use std::path::PathBuf;

use gpui::{
    div, prelude::*, px, Context, Entity, EventEmitter, MouseButton, MouseDownEvent, Pixels, Point, SharedString,
    Subscription, Window,
};

use crate::components::{MethodBadge, PopupMenu, TextInput, TextInputEvent};
use crate::fuzzy;
use crate::model::{Request, TreeNode};
use crate::theme::Theme;

/// Changes to the files of the tree, carried out by the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SidebarCommand {
    NewRequest { folder: String },
    NewFolder { parent: String },
    Rename { id: String },
    Duplicate { id: String },
    Delete { id: String },
    Move { id: String, to: String },
    /// Import an OpenAPI document or Insomnia export into a new folder in `folder`.
    Import { folder: String },
    /// Import folder `id` again from the `source:` recorded in its `_folder.yaml`.
    Reimport { id: String },
}

pub enum SidebarEvent {
    RequestSelected(Box<Request>),
    /// A request file that could not be read was clicked.
    InvalidSelected { id: String, file: PathBuf, error: String, conflicted: bool },
    /// Another environment was picked; `None` for no environment.
    EnvironmentChanged(Option<String>),
    /// The unset secrets warning was clicked.
    ShowSecrets,
    Command(SidebarCommand),
    /// A folder was collapsed or expanded.
    CollapsedChanged,
}

/// What is being dragged to move it.
#[derive(Clone)]
struct DraggedNode {
    id: String,
    label: SharedString,
}

impl Render for DraggedNode {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(theme.surface)
            .border_1()
            .border_color(theme.accent)
            .text_sm()
            .text_color(theme.text)
            .child(self.label.clone())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NodeKind {
    Folder,
    Request,
    Invalid,
    /// The empty space below the tree: the root folder.
    Root,
}

struct ContextMenu {
    id: String,
    kind: NodeKind,
    position: Point<Pixels>,
}

/// The request tree, mirroring `requests/`, and the environment switcher.
pub struct Sidebar {
    tree: Vec<TreeNode>,
    collapsed: HashSet<String>,
    /// The selected request or folder.
    selected: Option<String>,
    /// Requests with unsaved edits.
    edited: HashSet<String>,
    environments: Vec<String>,
    environment: Option<String>,
    environment_menu_open: bool,
    /// Files outside the tree that could not be read (config, environments, folders).
    problems: Vec<SharedString>,
    /// `!secret` variables of the selected environment without a value.
    unset_secrets: usize,
    filter: Entity<TextInput>,
    context_menu: Option<ContextMenu>,
    /// Git marks of request files, when the workspace is in a repository.
    git: Option<paralysis_git::GitStatus>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SidebarEvent> for Sidebar {}

/// One visible line of the flattened tree.
enum Row<'a> {
    Folder { id: &'a str, name: &'a str, depth: usize, expanded: bool },
    Request { item: &'a Request, depth: usize, detail: Option<&'a str> },
    Invalid { id: &'a str, name: &'a str, file: &'a PathBuf, error: &'a str, conflicted: bool, depth: usize },
}

fn parent_of(id: &str) -> &str {
    id.rsplit_once('/').map_or("", |(parent, _)| parent)
}

impl Sidebar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| TextInput::new(cx).placeholder("Filter requests"));
        let subscriptions = vec![cx.subscribe(&filter, |_, _, _: &TextInputEvent, cx| cx.notify())];
        Self {
            tree: Vec::new(),
            collapsed: HashSet::new(),
            selected: None,
            edited: HashSet::new(),
            environments: Vec::new(),
            environment: None,
            environment_menu_open: false,
            problems: Vec::new(),
            unset_secrets: 0,
            filter,
            context_menu: None,
            git: None,
            _subscriptions: subscriptions,
        }
    }

    /// Show a freshly loaded workspace.
    pub fn set_workspace(
        &mut self,
        tree: Vec<TreeNode>,
        environments: Vec<String>,
        environment: Option<String>,
        problems: Vec<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.environments = environments;
        self.environment = environment;
        self.set_tree(tree, problems, cx);
    }

    /// A reloaded tree, after a change on disk or a file operation. The selection is
    /// kept while its id exists.
    pub fn set_git(&mut self, git: Option<paralysis_git::GitStatus>, cx: &mut Context<Self>) {
        if self.git != git {
            self.git = git;
            cx.notify();
        }
    }

    pub fn set_tree(&mut self, tree: Vec<TreeNode>, problems: Vec<SharedString>, cx: &mut Context<Self>) {
        self.tree = tree;
        self.problems = problems;
        if self.selected.as_ref().is_some_and(|id| TreeNode::find(&self.tree, id).is_none()) {
            self.selected = None;
        }
        cx.notify();
    }

    pub fn set_collapsed(&mut self, collapsed: impl IntoIterator<Item = String>, cx: &mut Context<Self>) {
        self.collapsed = collapsed.into_iter().collect();
        cx.notify();
    }

    /// Collapsed folder ids, to keep in `local/state.yaml`.
    pub fn collapsed(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.collapsed.iter().cloned().collect();
        ids.sort();
        ids
    }

    /// Put a saved request in place of the one with the same id.
    pub fn update_request(&mut self, request: &Request, cx: &mut Context<Self>) {
        paralysis_workspace::replace_request(&mut self.tree, request);
        cx.notify();
    }

    /// The selected environment's name.
    pub fn environment(&self) -> Option<&str> {
        self.environment.as_deref()
    }

    /// The folder new requests go in: the selected folder, or the selected request's.
    pub fn current_folder(&self) -> String {
        match &self.selected {
            Some(id) => match TreeNode::find(&self.tree, id) {
                Some(TreeNode::Folder { .. }) => id.clone(),
                _ => parent_of(id).to_string(),
            },
            None => String::new(),
        }
    }

    /// Mark `id` as selected and expand the folders above it, without emitting.
    pub fn reveal(&mut self, id: &str, cx: &mut Context<Self>) {
        self.selected = Some(id.to_string());
        let mut parent = parent_of(id);
        while !parent.is_empty() {
            self.collapsed.remove(parent);
            parent = parent_of(parent);
        }
        cx.notify();
    }

    pub fn toggle_environment_menu(&mut self, cx: &mut Context<Self>) {
        self.environment_menu_open = !self.environment_menu_open && !self.environments.is_empty();
        cx.notify();
    }

    pub fn set_unset_secrets(&mut self, count: usize, cx: &mut Context<Self>) {
        if self.unset_secrets != count {
            self.unset_secrets = count;
            cx.notify();
        }
    }

    pub fn filter_input(&self) -> &Entity<TextInput> {
        &self.filter
    }

    fn set_environment(&mut self, ix: usize, cx: &mut Context<Self>) {
        let environment = self.environments.get(ix).cloned();
        self.environment_menu_open = false;
        if environment != self.environment {
            self.environment = environment.clone();
            cx.emit(SidebarEvent::EnvironmentChanged(environment));
        }
        cx.notify();
    }

    fn visible_rows(&self, query: &str) -> Vec<Row<'_>> {
        fn walk<'a>(nodes: &'a [TreeNode], depth: usize, collapsed: &HashSet<String>, out: &mut Vec<Row<'a>>) {
            for node in nodes {
                match node {
                    TreeNode::Folder { id, name, children, .. } => {
                        let expanded = !collapsed.contains(id);
                        out.push(Row::Folder { id, name, depth, expanded });
                        if expanded {
                            walk(children, depth + 1, collapsed, out);
                        }
                    }
                    TreeNode::Request(item) => out.push(Row::Request { item, depth, detail: None }),
                    TreeNode::Invalid { id, name, file, error, conflicted } => {
                        out.push(Row::Invalid { id, name, file, error, conflicted: *conflicted, depth })
                    }
                }
            }
        }
        let mut rows = Vec::new();
        if query.trim().is_empty() {
            walk(&self.tree, 0, &self.collapsed, &mut rows);
            return rows;
        }
        // Filtering: requests only, best match first, with their folder as detail.
        let requests = TreeNode::requests(&self.tree);
        let texts: Vec<String> = requests.iter().map(|r| format!("{} {} {}", r.id, r.name, r.url)).collect();
        for ix in fuzzy::rank(query, texts.iter().map(String::as_str)) {
            let item = requests[ix];
            let folder = parent_of(&item.id);
            rows.push(Row::Request { item, depth: 0, detail: (!folder.is_empty()).then_some(folder) });
        }
        rows
    }

    fn toggle_folder(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&id) {
            self.collapsed.insert(id);
        }
        cx.emit(SidebarEvent::CollapsedChanged);
        cx.notify();
    }

    pub fn set_edited(&mut self, id: String, edited: bool, cx: &mut Context<Self>) {
        let changed = if edited { self.edited.insert(id) } else { self.edited.remove(&id) };
        if changed {
            cx.notify();
        }
    }

    fn select(&mut self, event: SidebarEvent, cx: &mut Context<Self>) {
        self.selected = Some(match &event {
            SidebarEvent::RequestSelected(item) => item.id.clone(),
            SidebarEvent::InvalidSelected { id, .. } => id.clone(),
            _ => return,
        });
        cx.emit(event);
        cx.notify();
    }

    fn open_context_menu(&mut self, id: String, kind: NodeKind, event: &MouseDownEvent, cx: &mut Context<Self>) {
        if kind != NodeKind::Root {
            self.selected = Some(id.clone());
        }
        self.context_menu = Some(ContextMenu { id, kind, position: event.position });
        cx.stop_propagation();
        cx.notify();
    }

    fn render_context_menu(&self, menu: &ContextMenu, cx: &mut Context<Self>) -> impl IntoElement {
        let (id, kind) = (menu.id.clone(), menu.kind);
        let folder = match kind {
            NodeKind::Folder | NodeKind::Root => id.clone(),
            NodeKind::Request | NodeKind::Invalid => parent_of(&id).to_string(),
        };
        let mut items: Vec<(&str, SidebarCommand)> = vec![
            ("New request", SidebarCommand::NewRequest { folder: folder.clone() }),
            ("New folder", SidebarCommand::NewFolder { parent: folder }),
        ];
        if kind != NodeKind::Root {
            items.push(("Rename…", SidebarCommand::Rename { id: id.clone() }));
        }
        if kind == NodeKind::Request {
            items.push(("Duplicate", SidebarCommand::Duplicate { id: id.clone() }));
        }
        if kind != NodeKind::Request && kind != NodeKind::Invalid {
            items.push(("Import OpenAPI or Insomnia…", SidebarCommand::Import { folder: id.clone() }));
        }
        let imported = kind == NodeKind::Folder
            && matches!(
                TreeNode::find(&self.tree, &id),
                Some(TreeNode::Folder { settings, .. }) if settings.source.as_deref().and_then(paralysis_import::parse_source).is_some()
            );
        if imported {
            items.push(("Re-import from source", SidebarCommand::Reimport { id: id.clone() }));
        }
        if kind != NodeKind::Root {
            items.push(("Delete…", SidebarCommand::Delete { id: id.clone() }));
        }
        let labels: Vec<&str> = items.iter().map(|(label, _)| *label).collect();
        let commands: Vec<SidebarCommand> = items.iter().map(|(_, command)| command.clone()).collect();
        let pick = cx.entity().downgrade();
        let dismiss = pick.clone();
        PopupMenu::new("sidebar-context-menu", labels)
            .at(menu.position)
            .on_select(move |ix, _, cx| {
                let command = commands[ix].clone();
                pick.update(cx, |this, cx| {
                    this.context_menu = None;
                    cx.emit(SidebarEvent::Command(command));
                    cx.notify();
                })
                .ok();
            })
            .on_dismiss(move |_, cx| {
                dismiss
                    .update(cx, |this, cx| {
                        this.context_menu = None;
                        cx.notify();
                    })
                    .ok();
            })
    }

    fn render_environment(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        let label = match &self.environment {
            Some(name) => format!("{name} ▾"),
            None => "none".to_string(),
        };
        let sidebar = cx.entity().downgrade();
        let dismiss = sidebar.clone();

        div()
            .flex()
            .flex_col()
            .flex_none()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .id("environment")
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .h(px(36.))
                    .text_sm()
                    .text_color(theme.text_muted)
                    .when(!self.environments.is_empty(), |this| {
                        this.cursor_pointer()
                            .hover(|style| style.bg(theme.surface_hover))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_environment_menu(cx)))
                    })
                    .child("Environment")
                    .child(div().text_color(theme.text).child(label)),
            )
            .when(self.unset_secrets > 0, |this| {
                let count = self.unset_secrets;
                this.child(
                    div()
                        .id("unset-secrets")
                        .px_3()
                        .pb_2()
                        .text_xs()
                        .text_color(theme.warning)
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.text))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::ShowSecrets)))
                        .child(format!(
                            "⚠ {count} secret{} without a value: set {}",
                            if count == 1 { "" } else { "s" },
                            if count == 1 { "it" } else { "them" }
                        )),
                )
            })
            .when(self.environment_menu_open, |this| {
                let selected = self.environments.iter().position(|name| Some(name) == self.environment.as_ref());
                this.child(
                    div().flex().justify_end().px_2().child(
                        PopupMenu::new("environment-menu", self.environments.clone())
                            .selected(selected)
                            .on_select(move |ix, _, cx| {
                                sidebar.update(cx, |this, cx| this.set_environment(ix, cx)).ok();
                            })
                            .on_dismiss(move |_, cx| {
                                dismiss
                                    .update(cx, |this, cx| {
                                        this.environment_menu_open = false;
                                        cx.notify();
                                    })
                                    .ok();
                            }),
                    ),
                )
            })
            .child(div().px_2().pb_2().text_sm().child(self.filter.clone()))
    }
}

impl Render for Sidebar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        let indent = |depth: usize| px(8. + depth as f32 * 14.);
        let query = self.filter.read(cx).text().to_string();
        let filtering = !query.trim().is_empty();
        let (drop_bg, root_drop_bg) = (theme.surface_selected, theme.surface_hover);
        let git_badge = |mark: Option<paralysis_git::Mark>| {
            mark.map(|mark| {
                let color = match mark {
                    paralysis_git::Mark::Conflicted => theme.error,
                    paralysis_git::Mark::Modified => theme.warning,
                    paralysis_git::Mark::Added | paralysis_git::Mark::Untracked => theme.status_success,
                };
                div()
                    .flex_none()
                    .w(px(12.))
                    .text_xs()
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(color)
                    .child(mark.letter())
            })
        };

        let rows = self
            .visible_rows(&query)
            .into_iter()
            .map(|row| {
                let base = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(26.))
                    .pr_2()
                    .text_sm()
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.surface_hover));
                match row {
                    Row::Folder { id, name, depth, expanded } => {
                        let selected = self.selected.as_deref() == Some(id);
                        let id = id.to_string();
                        let (toggle, menu, drop) = (id.clone(), id.clone(), id.clone());
                        let dragged = DraggedNode { id: id.clone(), label: name.to_string().into() };
                        base.id(SharedString::from(format!("folder:{id}")))
                            .pl(indent(depth))
                            .text_color(theme.text_muted)
                            .when(selected, |row| row.bg(theme.surface_selected))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.selected = Some(toggle.clone());
                                this.toggle_folder(toggle.clone(), cx)
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, event, _, cx| {
                                    this.open_context_menu(menu.clone(), NodeKind::Folder, event, cx)
                                }),
                            )
                            .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
                            .drag_over::<DraggedNode>(move |style, _, _, _| style.bg(drop_bg))
                            .on_drop(cx.listener(move |_, dragged: &DraggedNode, _, cx| {
                                cx.emit(SidebarEvent::Command(SidebarCommand::Move {
                                    id: dragged.id.clone(),
                                    to: drop.clone(),
                                }))
                            }))
                            .child(if expanded { "▾" } else { "▸" })
                            .child(div().flex_1().min_w_0().truncate().child(name.to_string()))
                            .children(git_badge(self.git.as_ref().and_then(|git| git.folder_mark(&id))))
                            .into_any_element()
                    }
                    Row::Request { item, depth, detail } => {
                        let selected = self.selected.as_ref() == Some(&item.id);
                        let edited = self.edited.contains(&item.id);
                        let clicked = item.clone();
                        let menu = item.id.clone();
                        let dragged = DraggedNode { id: item.id.clone(), label: item.name.clone().into() };
                        base.id(SharedString::from(format!("request:{}", item.id)))
                            .pl(indent(depth) + px(14.))
                            .text_color(theme.text)
                            .when(selected, |row| row.bg(theme.surface_selected))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select(SidebarEvent::RequestSelected(Box::new(clicked.clone())), cx)
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, event, _, cx| {
                                    this.open_context_menu(menu.clone(), NodeKind::Request, event, cx)
                                }),
                            )
                            .when(!filtering, |row| {
                                row.on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
                            })
                            .child(div().w(px(52.)).flex_none().child(MethodBadge::new(&item.method)))
                            .child(div().flex_1().min_w_0().truncate().child(item.name.clone()))
                            .when_some(detail, |row, detail| {
                                row.child(div().flex_none().text_xs().text_color(theme.text_muted).child(detail.to_string()))
                            })
                            .when(edited, |row| {
                                row.child(div().flex_none().text_color(theme.warning).child("●"))
                            })
                            .children(git_badge(self.git.as_ref().and_then(|git| git.marks.get(&item.id).copied())))
                            .into_any_element()
                    }
                    Row::Invalid { id, name, file, error, conflicted, depth } => {
                        let selected = self.selected.as_deref() == Some(id);
                        let (id, file, error) = (id.to_string(), file.clone(), error.to_string());
                        let menu = id.clone();
                        base.id(SharedString::from(format!("invalid:{id}")))
                            .pl(indent(depth) + px(14.))
                            .text_color(theme.text_muted)
                            .when(selected, |row| row.bg(theme.surface_selected))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let event = SidebarEvent::InvalidSelected {
                                    id: id.clone(),
                                    file: file.clone(),
                                    error: error.clone(),
                                    conflicted,
                                };
                                this.select(event, cx)
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, event, _, cx| {
                                    this.open_context_menu(menu.clone(), NodeKind::Invalid, event, cx)
                                }),
                            )
                            .child(div().w(px(52.)).flex_none().text_xs().text_color(theme.error).child(if conflicted {
                                "MERGE"
                            } else {
                                "ERROR"
                            }))
                            .child(div().flex_1().min_w_0().truncate().child(name.to_string()))
                            .into_any_element()
                    }
                }
            })
            .collect::<Vec<_>>();

        let empty = rows.is_empty();
        let menu = self.context_menu.as_ref().map(|menu| self.render_context_menu(menu, cx).into_any_element());
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.surface)
            .child(self.render_environment(cx))
            .child(
                div()
                    .id("sidebar-tree")
                    .flex_1()
                    .overflow_y_scroll()
                    .py_1()
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event, _, cx| this.open_context_menu(String::new(), NodeKind::Root, event, cx)),
                    )
                    .drag_over::<DraggedNode>(move |style, _, _, _| style.bg(root_drop_bg))
                    .on_drop(cx.listener(|_, dragged: &DraggedNode, _, cx| {
                        cx.emit(SidebarEvent::Command(SidebarCommand::Move { id: dragged.id.clone(), to: String::new() }))
                    }))
                    .children(rows)
                    .when(empty, |this| {
                        this.child(div().px_3().py_2().text_sm().text_color(theme.text_muted).child(if filtering {
                            "No request matches."
                        } else {
                            "No requests yet. Press ⌘N or right-click here to add one."
                        }))
                    }),
            )
            .children(menu)
            .when(!self.problems.is_empty(), |this| {
                this.child(
                    div()
                        .id("sidebar-problems")
                        .flex_none()
                        .max_h(px(160.))
                        .overflow_y_scroll()
                        .px_3()
                        .py_2()
                        .border_t_1()
                        .border_color(theme.border)
                        .text_xs()
                        .text_color(theme.error)
                        .children(self.problems.iter().map(|problem| div().child(problem.clone()))),
                )
            })
    }
}
