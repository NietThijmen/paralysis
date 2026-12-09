use std::collections::HashSet;
use std::path::PathBuf;

use gpui::{div, prelude::*, px, Context, EventEmitter, SharedString, Window};

use crate::components::{MethodBadge, PopupMenu};
use crate::model::{Request, TreeNode};
use crate::theme::Theme;

pub enum SidebarEvent {
    RequestSelected(Box<Request>),
    /// A request file that could not be read was clicked.
    InvalidSelected { id: String, file: PathBuf, error: String, conflicted: bool },
    /// Another environment was picked; `None` for no environment.
    EnvironmentChanged(Option<String>),
    /// The unset secrets warning was clicked.
    ShowSecrets,
}

/// The request tree, mirroring `requests/`, and the environment switcher.
pub struct Sidebar {
    tree: Vec<TreeNode>,
    collapsed: HashSet<String>,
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
}

impl EventEmitter<SidebarEvent> for Sidebar {}

/// One visible line of the flattened tree.
enum Row<'a> {
    Folder { id: &'a str, name: &'a str, depth: usize, expanded: bool },
    Request { item: &'a Request, depth: usize },
    Invalid { id: &'a str, name: &'a str, file: &'a PathBuf, error: &'a str, conflicted: bool, depth: usize },
}

impl Sidebar {
    pub fn new(_cx: &mut Context<Self>) -> Self {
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
        }
    }

    pub fn set_unset_secrets(&mut self, count: usize, cx: &mut Context<Self>) {
        if self.unset_secrets != count {
            self.unset_secrets = count;
            cx.notify();
        }
    }

    /// Show a freshly loaded workspace. Selection and collapsed folders are kept where
    /// the ids still exist.
    pub fn set_workspace(
        &mut self,
        tree: Vec<TreeNode>,
        environments: Vec<String>,
        environment: Option<String>,
        problems: Vec<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.tree = tree;
        self.environments = environments;
        self.environment = environment;
        self.problems = problems;
        cx.notify();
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

    pub fn toggle_environment_menu(&mut self, cx: &mut Context<Self>) {
        self.environment_menu_open = !self.environment_menu_open && !self.environments.is_empty();
        cx.notify();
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

    fn visible_rows(&self) -> Vec<Row<'_>> {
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
                    TreeNode::Request(item) => out.push(Row::Request { item, depth }),
                    TreeNode::Invalid { id, name, file, error, conflicted } => {
                        out.push(Row::Invalid { id, name, file, error, conflicted: *conflicted, depth })
                    }
                }
            }
        }
        let mut rows = Vec::new();
        walk(&self.tree, 0, &self.collapsed, &mut rows);
        rows
    }

    fn toggle_folder(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&id) {
            self.collapsed.insert(id);
        }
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
    }
}

impl Render for Sidebar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        let indent = |depth: usize| px(8. + depth as f32 * 14.);

        let rows = self
            .visible_rows()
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
                        let id = id.to_string();
                        base.id(SharedString::from(format!("folder:{id}")))
                            .pl(indent(depth))
                            .text_color(theme.text_muted)
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_folder(id.clone(), cx)))
                            .child(if expanded { "▾" } else { "▸" })
                            .child(name.to_string())
                            .into_any_element()
                    }
                    Row::Request { item, depth } => {
                        let selected = self.selected.as_ref() == Some(&item.id);
                        let edited = self.edited.contains(&item.id);
                        let clicked = item.clone();
                        base.id(SharedString::from(format!("request:{}", item.id)))
                            .pl(indent(depth) + px(14.))
                            .text_color(theme.text)
                            .when(selected, |row| row.bg(theme.surface_selected))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select(SidebarEvent::RequestSelected(Box::new(clicked.clone())), cx)
                            }))
                            .child(div().w(px(44.)).child(MethodBadge::new(&item.method)))
                            .child(div().flex_1().min_w_0().truncate().child(item.name.clone()))
                            .when(edited, |row| {
                                row.child(div().flex_none().text_color(theme.warning).child("●"))
                            })
                            .into_any_element()
                    }
                    Row::Invalid { id, name, file, error, conflicted, depth } => {
                        let selected = self.selected.as_deref() == Some(id);
                        let (id, file, error) = (id.to_string(), file.clone(), error.to_string());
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
                            .child(div().w(px(44.)).text_xs().text_color(theme.error).child(if conflicted {
                                "CONFLICT"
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
                    .children(rows)
                    .when(empty, |this| {
                        this.child(
                            div()
                                .px_3()
                                .py_2()
                                .text_sm()
                                .text_color(theme.text_muted)
                                .child("No requests yet. Add .yaml files under .paralysis/requests/."),
                        )
                    }),
            )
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
