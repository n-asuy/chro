use gpui::prelude::*;
use gpui::{px, App, Window};

#[derive(IntoElement)]
pub struct ViewportHeightLimit<E: Styled + IntoElement + 'static> {
    pub element: E,
    pub fraction: f32,
    pub maximum: f32,
    pub inset: f32,
}

impl<E: Styled + IntoElement + 'static> RenderOnce for ViewportHeightLimit<E> {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        self.element
            .max_h(px((f32::from(window.viewport_size().height)
                * self.fraction
                - self.inset)
                .max(0.0)
                .min(self.maximum)))
    }
}
