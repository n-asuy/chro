use gpui::prelude::*;
use gpui::{div, px, App, ElementId, FocusHandle, Rgba, Window};

use super::{framer_ease_out, Motion, TweenExt};

/// Keeps one measured overlay alive while its rectangle moves or its opacity exits.
#[derive(IntoElement)]
pub struct RectOverlay {
    pub id: ElementId,
    pub rect: Option<[f32; 4]>,
    pub focus: Option<FocusHandle>,
    pub fill: Option<Rgba>,
    pub border: Option<Rgba>,
    pub motion: Motion,
    pub enter_ms: u64,
    pub exit_ms: u64,
}

impl RenderOnce for RectOverlay {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let rect = self.rect.filter(|_| {
            self.focus
                .as_ref()
                .is_none_or(|focus| focus.is_focused(window))
        });
        let last = window.with_global_id(self.id.clone(), |id, window| {
            window.with_element_state(id, |last: Option<Option<[f32; 4]>>, _window| {
                let last = rect.or(last.flatten());
                (last, last)
            })
        });
        let mut layer = div().absolute().inset_0();
        if let Some(target) = last {
            layer = layer.child(
                div()
                    .absolute()
                    .rounded(px(6.0))
                    .when_some(self.fill, |shape, fill| shape.bg(fill))
                    .when_some(self.border, |shape, border| {
                        shape.border_1().border_color(border)
                    })
                    .tween_values(
                        "rect",
                        target,
                        self.motion,
                        |shape, [left, top, width, height]| {
                            shape.left(px(left)).top(px(top)).w(px(width)).h(px(height))
                        },
                    ),
            );
        }
        div()
            .id(self.id)
            .absolute()
            .inset_0()
            .child(layer.tween_with(
                "opacity",
                if rect.is_some() { 1.0 } else { 0.0 },
                Motion::new(
                    if rect.is_some() {
                        self.enter_ms
                    } else {
                        self.exit_ms
                    },
                    framer_ease_out,
                ),
                |layer, opacity| layer.opacity(opacity),
            ))
    }
}
