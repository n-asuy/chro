//! Image revisions share a fixed viewport so flipping between them never
//! moves the controls. Split shows both at once.
use super::{image_of, DiffLayout, DiffScreen};
use crate::services::checkout::{FileChange, PanelCalls};
use crate::services::diff::{check_image_size, image_bytes, image_source, ImageSource, Side};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use gpui::{
    div, img, prelude::*, px, AnyElement, Context, ObjectFit, RenderImage, SharedString, Task,
};
use std::sync::Arc;

enum Revision {
    Absent,
    Loading { _task: Task<()> },
    Ready(Frame),
    Failed(&'static str),
}

struct Frame {
    image: Arc<RenderImage>,
    width: f32,
    height: f32,
}

impl Frame {
    fn decode(
        path: &str,
        bytes: Vec<u8>,
        renderer: gpui::SvgRenderer,
    ) -> Result<Self, &'static str> {
        let source = image_of(path, bytes).ok_or("Unsupported image format")?;
        // GPUI supersamples SVG. Compare logical sizes even across a format change.
        let scale = if source.format() == gpui::ImageFormat::Svg {
            gpui::SMOOTH_SVG_SCALE_FACTOR
        } else {
            1.
        };
        let image = source
            .to_image_data(renderer)
            .map_err(|_| "Cannot decode image")?;
        let size = image.size(0);
        if size.width.0 <= 0 || size.height.0 <= 0 {
            return Err("Empty image");
        }
        Ok(Self {
            image,
            width: size.width.0 as f32 / scale,
            height: size.height.0 as f32 / scale,
        })
    }

    // Contain both in the same logical canvas. Fitting each independently
    // would make a resize without a change in aspect ratio invisible.
    fn fractions(&self, other: &Revision) -> (f32, f32) {
        match other {
            Revision::Ready(frame) => (
                self.width / self.width.max(frame.width),
                self.height / self.height.max(frame.height),
            ),
            _ => (1., 1.),
        }
    }
}

impl Revision {
    fn load(
        calls: &PanelCalls,
        run: &str,
        change: &FileChange,
        side: Side,
        cx: &mut Context<DiffScreen>,
    ) -> Self {
        let (path, inline) = match image_source(change, side) {
            ImageSource::Absent => return Self::Absent,
            ImageSource::Inline(path, text) => {
                if let Err(reason) = check_image_size(text.len()) {
                    return Self::Failed(reason);
                }
                (path, Some(text.as_bytes().to_vec()))
            }
            ImageSource::Fetch(_, path) => (path, None),
        };
        let path = path.to_owned();
        let key = change.path().to_owned();
        let calls = calls.clone();
        let run = run.to_owned();
        let renderer = cx.svg_renderer();
        // Dropping the card (including on a fresh snapshot) cancels this task.
        Self::Loading {
            _task: cx.spawn(async move |this, cx| {
                let result = async {
                    let bytes = match inline {
                        Some(bytes) => bytes,
                        None => image_bytes(&calls, &run, side, &path).await?,
                    };
                    cx.background_spawn(async move { Frame::decode(&path, bytes, renderer) })
                        .await
                }
                .await;
                this.update(cx, |this, cx| {
                    if let Some(preview) = this.previews.get_mut(&key) {
                        let revision = match side {
                            Side::Before => &mut preview.before,
                            Side::After => &mut preview.after,
                        };
                        *revision = result.map_or_else(Self::Failed, Self::Ready);
                        cx.notify();
                    }
                })
                .ok();
            }),
        }
    }
}

pub(super) struct Preview {
    before: Revision,
    after: Revision,
    selected: Side,
}

impl Preview {
    pub(super) fn load(
        calls: &PanelCalls,
        run: &str,
        change: &FileChange,
        cx: &mut Context<DiffScreen>,
    ) -> Self {
        Self {
            before: Revision::load(calls, run, change, Side::Before, cx),
            after: Revision::load(calls, run, change, Side::After, cx),
            selected: Side::After,
        }
    }

    pub(super) fn body(
        &self,
        path: &str,
        layout: DiffLayout,
        cx: &mut Context<DiffScreen>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let both =
            matches!(self.before, Revision::Ready(_)) && matches!(self.after, Revision::Ready(_));
        let split = both && layout == DiffLayout::Split;
        let mut labels = div().flex().flex_row().gap(px(4.));
        let mut images = div().flex().flex_row().gap(px(4.));
        for (side, label, revision, other) in [
            (Side::Before, "Before", &self.before, &self.after),
            (Side::After, "After", &self.after, &self.before),
        ] {
            let mut title = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .min_h(px(44.))
                .rounded(px(6.))
                .text_center()
                .text_color(p.t300)
                .child(label);
            match revision {
                Revision::Absent => continue,
                Revision::Loading { .. } => {
                    title = title.child(fluid_ui::spinner::spinner(p.t300, 14.))
                }
                Revision::Failed(message) => title = title.child(*message),
                Revision::Ready(frame) => {
                    let (width, height) = frame.fractions(other);
                    let active = !both || split || self.selected == side;
                    title = title.when(active, |t| t.bg(p.muted).text_color(p.t200));
                    if active {
                        images = images.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h(px(if split { 180. } else { 280. }))
                                .flex()
                                .items_center()
                                .justify_center()
                                .overflow_hidden()
                                .child(
                                    img(frame.image.clone())
                                        .w(gpui::relative(width))
                                        .h(gpui::relative(height))
                                        .object_fit(ObjectFit::Contain),
                                ),
                        );
                    }
                }
            }
            let key = path.to_owned();
            labels = labels.child(
                title
                    .id(SharedString::from(format!("diff-{label}-{path}")))
                    .when(both && !split, |button| {
                        button.on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(preview) = this.previews.get_mut(&key) {
                                preview.selected = side;
                                cx.notify();
                            }
                        }))
                    }),
            );
        }
        div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(6.))
            .p(px(8.))
            .bg(p.bg90)
            .text_style(TextStyle::new(12.).weight(500.))
            .child(labels)
            .child(images)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_revisions_decode_and_malformed_bytes_fail() {
        let renderer = gpui::SvgRenderer::new(Arc::new(()));
        let decode = |bytes: &[u8]| Frame::decode("icon.SVG", bytes.to_vec(), renderer.clone());
        let old = decode(br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><circle r="5"/></svg>"#).unwrap();
        let new = decode(br#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="16"><circle r="8"/></svg>"#).unwrap();
        assert_eq!(old.fractions(&Revision::Ready(new)), (0.5, 1.));
        assert_eq!(old.fractions(&Revision::Failed("missing")), (1., 1.));
        assert!(decode(b"broken").is_err());
    }
}
