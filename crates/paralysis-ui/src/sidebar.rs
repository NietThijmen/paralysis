use std::collections::HashSet;

use gpui::{div, prelude::*, px, Context, EventEmitter, SharedString, Window};

use crate::components::MethodBadge;
use crate::model::{demo_tree, RequestItem, TreeNode};
use crate::theme::Theme;

pub enum SidebarEvent {
    RequestSelected(RequestItem),
}

/// The request tree, mirroring `requests/`.
pub struct Sidebar {
    tree: Vec<TreeNode>,
    collapsed: HashSet<SharedString>,
    selected: Option<SharedString>,
    /// Requests with unsaved edits.
    edited: HashSet<SharedString>,
    environment: SharedString,
}

impl EventEmitter<SidebarEvent> for Sidebar {}

/// One visible line of the flattened tree.
enum Row<'a> {
    Folder { id: &'a SharedString, name: &'a SharedString, depth: usize, expanded: bool },
    Request { item: &'a RequestItem, depth: usize },
}

impl Sidebar {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            tree: demo_tree(),
            collapsed: HashSet::new(),
            selected: None,
            edited: HashSet::new(),
            environment: "local".into(),
        }
    }

    fn visible_rows(&self) -> Vec<Row<'_>> {
        fn walk<'a>(nodes: &'a [TreeNode], depth: usize, collapsed: &HashSet<SharedString>, out: &mut Vec<Row<'a>>) {
            for node in nodes {
                match node {
                    TreeNode::Folder { id, name, children } => {
                        let expanded = !collapsed.contains(id);
                        out.push(Row::Folder { id, name, depth, expanded });
                        if expanded {
                            walk(children, depth + 1, collapsed, out);
                        }
                    }
                    TreeNode::Request(item) => out.push(Row::Request { item, depth }),
                }
            }
        }
        let mut rows = Vec::new();
        walk(&self.tree, 0, &self.collapsed, &mut rows);
        rows
    }

    fn toggle_folder(&mut self, id: SharedString, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&id) {
            self.collapsed.insert(id);
        }
        cx.notify();
    }

    pub fn set_edited(&mut self, id: SharedString, edited: bool, cx: &mut Context<Self>) {
        let changed = if edited { self.edited.insert(id) } else { self.edited.remove(&id) };
        if changed {
            cx.notify();
        }
    }

    fn select(&mut self, item: RequestItem, cx: &mut Context<Self>) {
        self.selected = Some(item.id.clone());
        cx.emit(SidebarEvent::RequestSelected(item));
        cx.notify();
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
                        let id = id.clone();
                        base.id(SharedString::from(format!("folder:{id}")))
                            .pl(indent(depth))
                            .text_color(theme.text_muted)
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_folder(id.clone(), cx)))
                            .child(if expanded { "▾" } else { "▸" })
                            .child(name.clone())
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
                            .on_click(cx.listener(move |this, _, _, cx| this.select(clicked.clone(), cx)))
                            .child(div().w(px(44.)).child(MethodBadge::new(&item.method)))
                            .child(div().flex_1().min_w_0().truncate().child(item.name.clone()))
                            .when(edited, |row| {
                                row.child(div().flex_none().text_color(theme.warning).child("●"))
                            })
                            .into_any_element()
                    }
                }
            })
            .collect::<Vec<_>>();

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.surface)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .h(px(36.))
                    .border_b_1()
                    .border_color(theme.border)
                    .text_sm()
                    .text_color(theme.text_muted)
                    .child("Environment")
                    .child(div().text_color(theme.text).child(format!("{} ▾", self.environment))),
            )
            .child(
                div()
                    .id("sidebar-tree")
                    .flex_1()
                    .overflow_y_scroll()
                    .py_1()
                    .children(rows),
            )
    }
}
