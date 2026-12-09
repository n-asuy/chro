//! A read-only rendered Markdown pane built on the native document renderer.

use gpui::prelude::*;
use gpui::{div, px, App, SharedString, Window};

use fluid_ui::{Badge, BadgeColor};

/// What the editor pane is showing, used only for the header label.
#[derive(Clone)]
pub enum EditorPaneKind {
    File(SharedString),
    WorktreeDiff,
}

#[derive(IntoElement)]
pub struct EditorPane {
    kind: EditorPaneKind,
    content: SharedString,
    theme: scene::Theme,
}

impl EditorPane {
    pub fn new(
        kind: EditorPaneKind,
        content: impl Into<SharedString>,
        theme: scene::Theme,
    ) -> Self {
        Self {
            kind,
            content: content.into(),
            theme,
        }
    }
}

impl RenderOnce for EditorPane {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let (label, color) = match &self.kind {
            EditorPaneKind::File(name) => (name.clone(), BadgeColor::Neutral),
            EditorPaneKind::WorktreeDiff => (SharedString::from("worktree diff"), BadgeColor::Blue),
        };

        // The body is built by the reused renderer: parsed markdown + theme in,
        // an element tree out. Read-only (caret not focused).
        let lines =
            render_gpui::render_document(self.content.as_ref(), 0, None, false, false, &self.theme);

        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(24.0))
                    .py(px(10.0))
                    .child(Badge::new(label).color(color)),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .px(px(24.0))
                    .pb(px(20.0))
                    .children(lines.into_iter().map(|(_, element)| element)),
            )
    }
}
