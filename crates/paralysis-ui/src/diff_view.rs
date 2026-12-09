//! Line diffs of two texts, shown unified with a few lines of context: a request file
//! against unsaved edits, or two history entries.

use gpui::{div, prelude::*, px, SharedString};
use similar::{ChangeTag, TextDiff};

use crate::theme::Theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Same,
    Removed,
    Added,
    /// `…` between hunks.
    Gap,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    pub text: String,
}

/// The diff of `old` → `new` with `context` unchanged lines around each change.
pub fn diff_lines(old: &str, new: &str, context: usize) -> Vec<DiffLine> {
    let diff = TextDiff::from_lines(old, new);
    let mut out = Vec::new();
    for (ix, group) in diff.grouped_ops(context).iter().enumerate() {
        if ix > 0 {
            out.push(DiffLine { kind: LineKind::Gap, text: "…".into() });
        }
        for op in group {
            for change in diff.iter_changes(op) {
                let kind = match change.tag() {
                    ChangeTag::Equal => LineKind::Same,
                    ChangeTag::Delete => LineKind::Removed,
                    ChangeTag::Insert => LineKind::Added,
                };
                out.push(DiffLine { kind, text: change.value().trim_end_matches(['\n', '\r']).to_string() });
            }
        }
    }
    out
}

/// A titled diff: `old_label` is the `-` side, `new_label` the `+` side.
#[derive(Clone, Debug)]
pub struct Diff {
    pub title: SharedString,
    pub old_label: SharedString,
    pub new_label: SharedString,
    pub lines: Vec<DiffLine>,
}

impl Diff {
    pub fn new(title: &str, old_label: &str, old: &str, new_label: &str, new: &str) -> Self {
        Self {
            title: title.to_string().into(),
            old_label: old_label.to_string().into(),
            new_label: new_label.to_string().into(),
            lines: diff_lines(old, new, 3),
        }
    }
}

/// The diff's lines, colored; for a scrolling container.
pub fn render(theme: &Theme, diff: &Diff) -> gpui::Div {
    let header = div()
        .flex()
        .gap_4()
        .pb_2()
        .text_xs()
        .child(div().text_color(theme.error).child(format!("− {}", diff.old_label)))
        .child(div().text_color(theme.status_success).child(format!("+ {}", diff.new_label)));
    let lines = diff.lines.iter().map(|line| {
        let (sign, color, bg) = match line.kind {
            LineKind::Same => (" ", theme.text_muted, None),
            LineKind::Removed => ("−", theme.error, Some(theme.error.opacity(0.12))),
            LineKind::Added => ("+", theme.status_success, Some(theme.status_success.opacity(0.12))),
            LineKind::Gap => (" ", theme.text_muted, None),
        };
        div()
            .flex()
            .min_h(px(16.))
            .when_some(bg, |this, bg| this.bg(bg))
            .child(div().w(px(16.)).flex_none().text_color(color).child(sign))
            .child(div().text_color(if line.kind == LineKind::Same { theme.text } else { color }).child(line.text.clone()))
    });
    div()
        .flex()
        .flex_col()
        .font_family(theme.font_mono.clone())
        .text_xs()
        .child(header)
        .children(lines)
        .when(diff.lines.is_empty(), |this| this.child(div().text_color(theme.text_muted).child("No differences.")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_changes_with_context() {
        let old = (1..=20).map(|n| format!("line {n}\n")).collect::<String>();
        let new = old.replace("line 3\n", "line three\n").replace("line 18\n", "");
        let lines = diff_lines(&old, &new, 1);
        let kinds: Vec<LineKind> = lines.iter().map(|l| l.kind).collect();
        assert_eq!(
            kinds,
            [
                LineKind::Same,
                LineKind::Removed,
                LineKind::Added,
                LineKind::Same,
                LineKind::Gap,
                LineKind::Same,
                LineKind::Removed,
                LineKind::Same
            ]
        );
        assert_eq!(lines[2].text, "line three");
        assert!(diff_lines("a\n", "a\n", 3).is_empty());
    }
}
