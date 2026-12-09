//! Both shells use GPUI's single window-owned animation clock.
pub use gpui::FrameDemand;
use gpui::{App, FrameTarget, Window};
use std::time::Duration;

pub fn request(demand: FrameDemand, window: &mut Window, cx: &mut App, root: bool) {
    window.request_frame(
        demand,
        if root {
            FrameTarget::View
        } else {
            FrameTarget::Paint
        },
        cx,
    );
}
/// Requests a frame once `delay` has passed. While motion lands at once
/// (a frozen parity clock) nothing it would show can change, so no frame
/// is requested: a caret's blink, for one, never changes phase there.
pub fn after(delay: Duration, window: &mut Window, cx: &mut App, root: bool) {
    if super::lands_at_once() {
        return;
    }
    window.request_frame_after(
        delay,
        if root {
            FrameTarget::View
        } else {
            FrameTarget::Paint
        },
        cx,
    );
}
