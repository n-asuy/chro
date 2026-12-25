//! Media files. Images draw with GPUI's decoder, fitted on the tonal background
//! under the media header (dimensions and zoom; GPUI images do not rotate, so
//! Rotate is not offered) with the path footer. PDFs show PDFKit's pages under
//! the media header (page count, zoom 50%–300% in 25% steps, rotate); video and
//! audio play in the system player (src/bridge/media.rs).
use super::{editor_status, file_nav_bar, tool_button};
use crate::bridge::media::{MediaPlayer, PdfPages, PDF_ZOOM_MAX, PDF_ZOOM_MIN};
use crate::screens::diff::image_of;
use crate::screens::dock::Panels;
use crate::services::checkout::CheckoutScope;
use crate::services::editor::ViewerKind;
use crate::services::files::file_name;
use crate::shell::FileLocation;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::icon_button;
use gpui::{
    div, img, prelude::*, px, AnyElement, App, Context, Image, IntoElement, ObjectFit, Rgba, Task,
    Window,
};
use std::rc::Rc;
use std::sync::Arc;

/// image-viewer.tsx's zoom: 25%–800%, doubling steps.
const ZOOM_MIN: f32 = 0.25;
const ZOOM_MAX: f32 = 8.;

enum Load<T> {
    Loading,
    Loaded(T),
    Failed(String),
}

/// Reads a media file's bytes.
fn load_bytes<V: 'static>(
    panels: &Rc<Panels>,
    location: &FileLocation,
    failure: &'static str,
    cx: &mut Context<V>,
    done: impl FnOnce(&mut V, Result<(Vec<u8>, String), String>, &mut Context<V>) + 'static,
) -> Task<()> {
    let (panels, location) = (panels.clone(), location.clone());
    cx.spawn(async move |this, cx| {
        let scope: CheckoutScope = panels
            .calls
            .scope(&location.project_id, location.session_id.as_deref())
            .await;
        let result = panels
            .editor
            .read_binary(&location.path, &scope)
            .await
            .map_err(|e| {
                if e.message.is_empty() {
                    failure.to_owned()
                } else {
                    e.message
                }
            });
        this.update(cx, |this, cx| {
            done(this, result, cx);
            cx.notify();
        })
        .ok();
    })
}

/// `.mv-foot`: the path and a size.
fn media_footer(path: &str, detail: Option<String>, cx: &App) -> impl IntoElement {
    let p = cx.palette();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(16.))
        .px(px(16.))
        .h(px(40.))
        .w_full()
        .bg(p.bg90)
        .border_t_1()
        .border_color(p.border)
        .text_style(TextStyle::new(12.5))
        .text_color(p.t300)
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(path.to_owned()),
        )
        .children(detail.map(|d| div().whitespace_nowrap().child(d)))
}

/// A decoded image and its pixel dimensions when the header gives them.
type LoadedImage = (Arc<Image>, Option<(u32, u32)>);

pub struct ImageScreen {
    panels: Rc<Panels>,
    location: FileLocation,
    image: Load<LoadedImage>,
    zoom: f32,
    viewer_failed: bool,
    _load: Task<()>,
}

impl ImageScreen {
    pub fn new(panels: Rc<Panels>, location: FileLocation, cx: &mut Context<Self>) -> Self {
        let path = location.path.clone();
        let load = load_bytes(
            &panels,
            &location,
            "Failed to load image",
            cx,
            move |this: &mut Self, result, _| {
                this.image =
                    match result.map(|(bytes, _)| (dimensions(&bytes), image_of(&path, bytes))) {
                        Ok((size, Some(image))) => Load::Loaded((image, size)),
                        Ok((_, None)) => Load::Failed("Failed to load image".into()),
                        Err(message) => Load::Failed(message),
                    };
            },
        );
        Self {
            panels,
            location,
            image: Load::Loading,
            zoom: 1.,
            viewer_failed: false,
            _load: load,
        }
    }

    fn fullscreen(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Load::Loaded((image, _)) = &self.image else {
            return;
        };
        let shown = crate::bridge::image_viewer::ViewerImage {
            bytes: image.bytes.clone(),
            name: Some(file_name(&self.location.path).to_owned()),
        };
        if let Some(task) = crate::bridge::image_viewer::present(vec![shown], 0, false, window, cx)
        {
            task.detach();
            self.viewer_failed = false;
        } else {
            self.viewer_failed = true;
        }
        cx.notify();
    }
}

/// Pixel dimensions from a PNG, GIF or JPEG header.
fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.starts_with(b"\x89PNG") && bytes.len() >= 24 {
        let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
        let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
        return Some((w, h));
    }
    if bytes.starts_with(b"GIF8") && bytes.len() >= 10 {
        return Some((
            u16::from_le_bytes([bytes[6], bytes[7]]) as u32,
            u16::from_le_bytes([bytes[8], bytes[9]]) as u32,
        ));
    }
    if bytes.starts_with(&[0xFF, 0xD8]) {
        let mut i = 2;
        while i + 9 < bytes.len() {
            if bytes[i] != 0xFF {
                return None;
            }
            let marker = bytes[i + 1];
            let length = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
            if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
                let h = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]) as u32;
                return Some((w, h));
            }
            i += 2 + length;
        }
    }
    None
}

impl Render for ImageScreen {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let bar = file_nav_bar(&self.panels, &self.location.path, None, cx);
        let body =
            match &self.image {
                Load::Loading => div()
                    .flex_1()
                    .bg(p.bg90)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(editor_status("Loading image...", false, cx))
                    .into_any_element(),
                Load::Failed(_) => div()
                    .flex_1()
                    .bg(p.bg90)
                    .flex()
                    .child(editor_status("Failed to load image", true, cx))
                    .into_any_element(),
                Load::Loaded((image, size)) => {
                    let meta = size.map(|(w, h)| format!("{w} × {h}"));
                    let zoom = self.zoom;
                    let header =
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.))
                            .pl(px(16.))
                            .pr(px(6.))
                            .h(px(52.))
                            .border_b_1()
                            .border_color(p.border)
                            .child(
                                div()
                                    .flex_1()
                                    .text_style(TextStyle::new(13.))
                                    .text_color(p.t300)
                                    .child(meta.clone().unwrap_or_default()),
                            )
                            .child(div().when(zoom <= ZOOM_MIN, |b| b.opacity(0.4)).child(
                                icon_button(
                                    "zoom-out",
                                    "zoom-out",
                                    cx,
                                    cx.listener(|this, _, _, cx| {
                                        this.zoom = (this.zoom / 2.).max(ZOOM_MIN);
                                        cx.notify();
                                    }),
                                ),
                            ))
                            .child(
                                div()
                                    .min_w(px(52.))
                                    .flex()
                                    .justify_center()
                                    .text_style(TextStyle::new(13.))
                                    .text_color(p.t300)
                                    .child(format!("{}%", (zoom * 100.).round() as i32)),
                            )
                            .child(div().when(zoom >= ZOOM_MAX, |b| b.opacity(0.4)).child(
                                icon_button(
                                    "zoom-in",
                                    "zoom-in",
                                    cx,
                                    cx.listener(|this, _, _, cx| {
                                        this.zoom = (this.zoom * 2.).min(ZOOM_MAX);
                                        cx.notify();
                                    }),
                                ),
                            ))
                            .when(cfg!(target_os = "ios"), |header| {
                                header.child(icon_button(
                                    "image-fullscreen",
                                    "maximize-2",
                                    cx,
                                    cx.listener(|this, _, window, cx| this.fullscreen(window, cx)),
                                ))
                            });
                    let fitted = img(image.clone())
                        .object_fit(ObjectFit::Contain)
                        .w(gpui::relative(zoom))
                        .h(gpui::relative(zoom));
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .child(header)
                        .when(self.viewer_failed, |body| {
                            body.child(editor_status("Full-screen preview unavailable", true, cx))
                        })
                        .child(
                            div()
                                .id("image-viewport")
                                .when(cfg!(target_os = "ios"), |view| {
                                    view.on_click(cx.listener(|this, _, window, cx| {
                                        this.fullscreen(window, cx)
                                    }))
                                })
                                .flex_1()
                                .min_h_0()
                                .overflow_scroll()
                                .bg(p.bg90)
                                .p(px(32.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(fitted),
                        )
                        .child(media_footer(
                            &self.location.path,
                            meta.map(|m| format!("{m} px")),
                            cx,
                        ))
                        .into_any_element()
                }
            };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .child(bar)
            .child(body)
    }
}

/// pdf-viewer.tsx's zoom steps.
const PDF_ZOOM_STEP: f64 = 0.25;

/// `.mv-h`: the media header (page count, zoom out, the zoom, zoom in, a
/// rule, rotate).
fn media_header(
    meta: String,
    zoom: f64,
    (minimum, maximum): (f64, f64),
    cx: &mut Context<MediaScreen>,
) -> impl IntoElement {
    let p = cx.palette().clone();
    let can_out = zoom > minimum + 1e-9;
    let can_in = zoom < maximum - 1e-9;
    let mut ground = p.bg;
    ground.a = 0.95;
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.))
        .pl(px(16.))
        .pr(px(6.))
        .h(px(52.))
        .bg(ground)
        .border_b_1()
        .border_color(p.border)
        .child(
            div()
                .flex_1()
                .text_style(TextStyle::new(13.))
                .text_color(p.t300)
                .child(meta),
        )
        .child(div().when(!can_out, |b| b.opacity(0.4)).child(tool_button(
            "zoom-out",
            "zoom-out",
            17.,
            cx,
            cx.listener(move |this, _, _, cx| {
                if can_out {
                    this.zoom_by(-PDF_ZOOM_STEP, cx);
                }
            }),
        )))
        .child(
            div()
                .min_w(px(52.))
                .flex()
                .justify_center()
                .text_style(TextStyle::new(13.))
                .text_color(p.t300)
                .child(format!("{}%", (zoom * 100.).round() as i64)),
        )
        .child(div().when(!can_in, |b| b.opacity(0.4)).child(tool_button(
            "zoom-in",
            "zoom-in",
            17.,
            cx,
            cx.listener(move |this, _, _, cx| {
                if can_in {
                    this.zoom_by(PDF_ZOOM_STEP, cx);
                }
            }),
        )))
        .child(div().mx(px(4.)).w(px(1.)).h(px(16.)).bg(p.border))
        .child(tool_button(
            "rotate",
            "rotate-cw",
            17.,
            cx,
            cx.listener(|this, _, _, cx| this.rotate(cx)),
        ))
}

/// What a PDF, video or audio screen shows once its bytes are here.
enum Viewer {
    /// The bytes, until the first render with a window makes the view.
    Bytes(Vec<u8>),
    Pdf(PdfPages),
    Player(MediaPlayer),
    Failed,
}

/// PDFs (PDFKit's pages under the media header) and video and audio (the
/// system player), over the path footer.
pub struct MediaScreen {
    panels: Rc<Panels>,
    location: FileLocation,
    kind: ViewerKind,
    viewer: Load<Viewer>,
    zoom: f64,
    rotation: i64,
    _load: Task<()>,
}

impl MediaScreen {
    pub fn new(
        panels: Rc<Panels>,
        location: FileLocation,
        kind: ViewerKind,
        cx: &mut Context<Self>,
    ) -> Self {
        let load = load_bytes(
            &panels,
            &location,
            Self::failure(kind),
            cx,
            |this: &mut Self, result, _| {
                this.viewer = match result {
                    Ok((bytes, _)) => Load::Loaded(Viewer::Bytes(bytes)),
                    Err(message) => Load::Failed(message),
                };
            },
        );
        Self {
            panels,
            location,
            kind,
            viewer: Load::Loading,
            zoom: 1.,
            rotation: 0,
            _load: load,
        }
    }

    fn failure(kind: ViewerKind) -> &'static str {
        match kind {
            ViewerKind::Pdf => "Failed to load PDF",
            ViewerKind::Video => "Failed to load video",
            _ => "Failed to load audio",
        }
    }

    fn zoom_by(&mut self, step: f64, cx: &mut Context<Self>) {
        self.zoom = (self.zoom + step).clamp(PDF_ZOOM_MIN, PDF_ZOOM_MAX);
        if let Load::Loaded(Viewer::Pdf(pages)) = &self.viewer {
            pages.set_zoom(self.zoom);
        }
        cx.notify();
    }

    fn rotate(&mut self, cx: &mut Context<Self>) {
        self.rotation = (self.rotation + 90) % 360;
        if let Load::Loaded(Viewer::Pdf(pages)) = &self.viewer {
            pages.set_rotation(self.rotation);
        }
        cx.notify();
    }

    /// Makes the platform's view the first time the bytes render.
    fn make_viewer(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Load::Loaded(Viewer::Bytes(bytes)) = &self.viewer else {
            return;
        };
        let ground: Rgba = cx.palette().bg90.into();
        let made = match self.kind {
            ViewerKind::Pdf => PdfPages::new(bytes, ground, window, cx).map(Viewer::Pdf),
            _ => MediaPlayer::new(bytes, file_name(&self.location.path), ground, window, cx)
                .map(Viewer::Player),
        };
        self.viewer = Load::Loaded(made.unwrap_or(Viewer::Failed));
    }
}

impl Render for MediaScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.make_viewer(window, cx);
        let p = cx.palette().clone();
        let bar = file_nav_bar(&self.panels, &self.location.path, None, cx);
        let failure = Self::failure(self.kind);
        let tonal = |content: AnyElement| {
            div()
                .flex_1()
                .min_h_0()
                .bg(p.bg90)
                .flex()
                .child(content)
                .into_any_element()
        };
        let body = match &self.viewer {
            Load::Loading => tonal(
                editor_status(
                    match self.kind {
                        ViewerKind::Pdf => "Loading PDF...",
                        ViewerKind::Video => "Loading video...",
                        // The desktop's audio viewer shows no loading line.
                        _ => "",
                    },
                    false,
                    cx,
                )
                .into_any_element(),
            ),
            Load::Failed(message) => {
                tonal(editor_status(message.clone(), true, cx).into_any_element())
            }
            Load::Loaded(Viewer::Bytes(_) | Viewer::Failed) => {
                tonal(editor_status(failure, true, cx).into_any_element())
            }
            Load::Loaded(Viewer::Pdf(pages)) => {
                let count = format!("{} pages", pages.page_count());
                let element = pages.element().into_any_element();
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(media_header(
                        count.clone(),
                        self.zoom,
                        (PDF_ZOOM_MIN, PDF_ZOOM_MAX),
                        cx,
                    ))
                    .child(div().flex_1().min_h_0().bg(p.bg90).child(element))
                    .child(media_footer(&self.location.path, Some(count), cx))
                    .into_any_element()
            }
            Load::Loaded(Viewer::Player(player)) => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(div().flex_1().min_h_0().bg(p.bg90).child(player.element()))
                .child(media_footer(&self.location.path, None, cx))
                .into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .child(bar)
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::dimensions;

    #[test]
    fn image_headers_give_dimensions() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(640u32.to_be_bytes());
        png.extend(480u32.to_be_bytes());
        assert_eq!(dimensions(&png), Some((640, 480)));
        assert_eq!(dimensions(b"GIF89a\x10\0\x20\0"), Some((16, 32)));
        assert_eq!(dimensions(b"nope"), None);
    }
}
