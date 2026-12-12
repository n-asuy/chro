//! The read-only terminal pane and the header shared by every terminal
//! surface. Neither touches a process.

use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, App, SharedString, Window};

use crate::terminal_element::{TerminalMetrics, DEFAULT_FONT_SIZE};
use fluid_ui::{Badge, BadgeColor};

pub(crate) const GRID_PADDING: f32 = 12.0;

/// Compute the visible grid using the same metrics as terminal painting.
pub(crate) fn grid_size(
    bounds: gpui::Bounds<gpui::Pixels>,
    metrics: TerminalMetrics,
) -> (u16, u16) {
    let columns = ((f32::from(bounds.size.width) - GRID_PADDING * 2.0) / metrics.cell_width)
        .floor()
        .max(1.0) as u16;
    let rows = ((f32::from(bounds.size.height) - GRID_PADDING * 2.0) / metrics.line_height)
        .floor()
        .max(1.0) as u16;
    (columns, rows)
}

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
                    .text_size(px(DEFAULT_FONT_SIZE))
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

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{size, Bounds};

    #[test]
    fn grid_size_uses_scaled_cells_and_keeps_at_least_one_cell() {
        let bounds = Bounds::new(gpui::point(px(0.0), px(0.0)), size(px(824.0), px(564.0)));
        assert_eq!(grid_size(bounds, TerminalMetrics::default()), (100, 30));
        assert_eq!(grid_size(bounds, TerminalMetrics::new(14.0)), (89, 26));
        assert_eq!(
            grid_size(Bounds::default(), TerminalMetrics::new(24.0)),
            (1, 1)
        );
    }
}
