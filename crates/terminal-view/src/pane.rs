//! The read-only terminal pane and the header shared by every terminal
//! surface. Neither touches a process.

use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, App, SharedString, Window};

use fluid_ui::{Badge, BadgeColor};

pub(crate) const GRID_PADDING: f32 = 12.0;

/// Compatibility snapshot pane used by callers that already own decoded
/// lines. New interactive terminals should use `TerminalSession`.
#[derive(IntoElement)]
pub struct TerminalPane {
    title: SharedString,
    state_label: SharedString,
    lines: Vec<SharedString>,
}

impl TerminalPane {
    pub fn new(
        title: impl Into<SharedString>,
        state_label: impl Into<SharedString>,
        lines: Vec<SharedString>,
    ) -> Self {
        Self {
            title: title.into(),
            state_label: state_label.into(),
            lines,
        }
    }
}

impl RenderOnce for TerminalPane {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let ready = self.state_label.as_ref() == "ready";
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(0x14161A))
            .child(header(self.title, self.state_label, ready, None))
            .child(
                div()
                    .flex_1()
                    .px(px(GRID_PADDING))
                    .pb(px(GRID_PADDING))
                    .font_family(crate::terminal_element::TERMINAL_FONT)
                    .text_size(px(12.5))
                    .text_color(rgb(0xC8CCD4))
                    .children(self.lines.into_iter().map(|line| div().child(line))),
            )
    }
}

pub(crate) fn header(
    title: impl Into<SharedString>,
    status: impl Into<SharedString>,
    ready: bool,
    action: Option<AnyElement>,
) -> impl IntoElement {
    div()
        .w_full()
        .h(px(38.0))
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .px(px(12.0))
        .border_b_1()
        .border_color(rgb(0x282B32))
        .child(
            div()
                .text_size(px(11.5))
                .text_color(rgb(0xD9DEE7))
                .child(title.into()),
        )
        .child(
            div()
                .ml_auto()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(Badge::new(status.into()).color(if ready {
                    BadgeColor::Green
                } else {
                    BadgeColor::Neutral
                }))
                .children(action),
        )
}
