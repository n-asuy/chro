//! Pieces shared by the conversation card and the right pane: hairline
//! buttons, the status dot and the screen itself.
use super::*;

/// A 28 px button on the card surface, optionally filled with the primary.
pub(super) fn text_button(label: &'static str, glyph: Option<&'static str>, primary: bool) -> Div {
    let (fg, icon_fg) = if primary {
        (p::primary_foreground(), p::primary_foreground())
    } else {
        (p::text(), p::muted())
    };
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(10.))
        .h(px(28.))
        .rounded(px(7.))
        .border_1()
        .text_size(px(12.5))
        .text_color(fg)
        .whitespace_nowrap()
        .cursor_pointer()
        .map(|button| {
            if primary {
                button
                    .border_color(gpui::transparent_black())
                    .bg(p::blue())
                    .hover(|s| s.opacity(0.92))
            } else {
                button
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .hover(|s| s.bg(p::hover()))
            }
        })
        .when_some(glyph, |button, glyph| {
            button.child(icon(glyph, 13., icon_fg))
        })
        .child(label)
}

/// A quiet 28 px square icon button.
pub(super) fn icon_button(glyph: &'static str) -> Div {
    div()
        .flex_none()
        .size(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .cursor_pointer()
        .hover(|s| s.bg(p::hover()))
        .child(icon(glyph, 15., p::quiet_text()))
}

pub(super) fn dot(color: gpui::Rgba) -> Div {
    div().flex_none().size(px(7.)).rounded_full().bg(color)
}

impl ChroShell {
    /// The screen of `step`, resolved only after the privacy check through
    /// the same backend as conversation attachments (including remote
    /// workspaces). `overlay` draws the agent's cursor and target.
    pub(super) fn capture_image(
        &self,
        tab: TabId,
        step: &Step,
        overlay: bool,
        fit: ObjectFit,
        cx: &App,
    ) -> Div {
        let frame = div()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(p::hover());
        let source = step.image.as_ref().and_then(|src| {
            if src.starts_with("data:image/") {
                return Some(src.clone());
            }
            match self.resolved_local_image(tab, src, true, ShellHost::now(cx), cx) {
                ResolvedLocalImage::Found { url, .. } => Some(url),
                _ => None,
            }
        });
        let Some(source) = source else {
            return frame.flex().items_center().justify_center().child(icon(
                "image",
                14.,
                p::quiet_text(),
            ));
        };
        let image = conversation_image(source).size_full().object_fit(fit);
        let [w, h] = step.viewport.unwrap_or([1280., 800.]);
        let cursor = step.cursor;
        let target = step.bounds;
        frame.child(image).when(overlay, |frame| {
            frame.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let scale = (f32::from(bounds.size.width) / w)
                            .min(f32::from(bounds.size.height) / h);
                        let at = |x: f32, y: f32| {
                            point(
                                bounds.center().x + px((x - w / 2.) * scale),
                                bounds.center().y + px((y - h / 2.) * scale),
                            )
                        };
                        if let Some([x, y, width, height]) = target {
                            for (stroke, color) in [(8., p::primary_alpha(0.15)), (1.5, p::blue())]
                            {
                                let mut path = gpui::PathBuilder::stroke(px(stroke));
                                path.move_to(at(x, y));
                                for pt in [
                                    at(x + width, y),
                                    at(x + width, y + height),
                                    at(x, y + height),
                                    at(x, y),
                                ] {
                                    path.line_to(pt)
                                }
                                if let Ok(path) = path.build() {
                                    window.paint_path(path, color)
                                }
                            }
                        }
                        if let Some([x, y]) = cursor {
                            let origin = at(x, y);
                            let mut path = gpui::PathBuilder::fill();
                            path.move_to(origin);
                            for (dx, dy) in [(4., 16.), (7., 10.), (14., 9.), (0., 0.)] {
                                path.line_to(origin + point(px(dx), px(dy)))
                            }
                            if let Ok(path) = path.build() {
                                window.paint_path(path, p::blue())
                            }
                        }
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
        })
    }

    /// The full-width screen at the page's own aspect ratio.
    pub(super) fn capture_screen(&self, tab: TabId, step: &Step, overlay: bool, cx: &App) -> Div {
        let [w, h] = step.viewport.unwrap_or([1280., 800.]);
        let mut screen = div()
            .w_full()
            .flex_none()
            .rounded(px(6.))
            .overflow_hidden()
            .border_1()
            .border_color(p::card_border())
            .child(self.capture_image(tab, step, overlay, ObjectFit::Contain, cx));
        // Full-page captures would otherwise push everything off screen.
        screen.style().aspect_ratio = Some((w / h).clamp(0.75, 2.4));
        screen
    }
}
