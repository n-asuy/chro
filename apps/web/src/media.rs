//! Media of the web client: the bundled fonts, video thumbnails drawn by the
//! browser's own decoder, and the screen the page is on.
//!
//! The native speech engine and screen capture belong to the desktop
//! installation, so voice and capture are `Unsupported`.

use std::cell::RefCell;
use std::rc::Rc;

use futures::channel::oneshot;
use ui_core::host::{
    Blob, Handle, HostError, HostFuture, HostStream, Media, Method, Rect, Request, Screen,
    ScreenRegion, Transport as _, VoiceCommand, VoiceEvent,
};
use wasm_bindgen::{JsCast as _, closure::Closure};

use crate::WebTransport;
use crate::js::{self, Listener, ready};

/// The bundle's font list, which `bundle/assemble.mjs` writes beside the
/// fonts.
const FONT_INDEX: &str = "/fonts/index.json";

pub struct WebMedia {
    transport: WebTransport,
}

impl WebMedia {
    pub fn new(transport: WebTransport) -> Self {
        Self { transport }
    }
}

/// Every font file the bundle ships, read through `transport`.
pub(crate) async fn bundled_fonts(transport: &WebTransport) -> Result<Vec<Blob>, HostError> {
    let get = |path: String| {
        transport.request(Request {
            method: Method::Get,
            path_and_query: path,
            content_type: None,
            body: Vec::new(),
        })
    };
    let index = get(FONT_INDEX.into()).await?;
    if index.status != 200 {
        return Err(HostError::Io(format!(
            "{FONT_INDEX} answered HTTP {}",
            index.status
        )));
    }
    let names: Vec<String> = serde_json::from_slice(&index.body)
        .map_err(|error| HostError::Io(format!("{FONT_INDEX}: {error}")))?;
    let mut fonts = Vec::with_capacity(names.len());
    for name in names {
        let response = get(format!("/fonts/{name}")).await?;
        if response.status != 200 {
            return Err(HostError::Io(format!(
                "the font {name} answered HTTP {}",
                response.status
            )));
        }
        fonts.push(Blob {
            name,
            mime: "font/ttf".into(),
            bytes: response.body,
        });
    }
    Ok(fonts)
}

/// Resolves when `target` fires `event`, or fails when it fires `error`.
async fn next_event(
    target: &web_sys::EventTarget,
    event: &'static str,
    failure: &'static str,
) -> Result<(), HostError> {
    let (sender, receiver) = oneshot::channel();
    let sender = Rc::new(RefCell::new(Some(sender)));
    let settle = move |sender: &Rc<RefCell<Option<oneshot::Sender<_>>>>, result| {
        if let Some(sender) = sender.borrow_mut().take() {
            let _ = sender.send(result);
        }
    };
    let _done = Listener::new(target, event, {
        let sender = sender.clone();
        move |_| settle(&sender, Ok(()))
    })?;
    let _failed = Listener::new(target, "error", move |_| {
        settle(&sender, Err(HostError::InvalidInput(failure.into())))
    })?;
    receiver.await.unwrap_or(Err(HostError::Cancelled))
}

/// The first frame of `source` as a PNG, decoded by the browser.
async fn thumbnail(source: Blob) -> Result<Blob, HostError> {
    let blob = crate::interaction::js_blob(&source.bytes, &source.mime)?;
    let url =
        web_sys::Url::create_object_url_with_blob(&blob).map_err(|error| js::host_error(&error))?;
    let drawn = async {
        let document = js::document()?;
        let video: web_sys::HtmlVideoElement = document
            .create_element("video")
            .map_err(|error| js::host_error(&error))?
            .unchecked_into();
        video.set_muted(true);
        video.set_preload("auto");
        video.set_src(&url);
        next_event(&video, "loadeddata", "the browser cannot decode this video").await?;
        // A frame a little in, past a black first frame, as a poster shows.
        let duration = video.duration();
        let at = if duration.is_finite() {
            (duration / 2.0).min(0.1)
        } else {
            0.0
        };
        video.set_current_time(at);
        next_event(&video, "seeked", "the browser cannot seek this video").await?;
        let (width, height) = (video.video_width(), video.video_height());
        if width == 0 || height == 0 {
            return Err(HostError::InvalidInput("the video has no picture".into()));
        }
        let canvas: web_sys::HtmlCanvasElement = document
            .create_element("canvas")
            .map_err(|error| js::host_error(&error))?
            .unchecked_into();
        canvas.set_width(width);
        canvas.set_height(height);
        let context: web_sys::CanvasRenderingContext2d = canvas
            .get_context("2d")
            .map_err(|error| js::host_error(&error))?
            .ok_or_else(|| HostError::Io("the browser gave no 2D canvas".into()))?
            .unchecked_into();
        context
            .draw_image_with_html_video_element(&video, 0.0, 0.0)
            .map_err(|error| js::host_error(&error))?;
        let (sender, receiver) = oneshot::channel();
        let callback = Closure::once(move |png: Option<web_sys::Blob>| {
            let _ = sender.send(png);
        });
        canvas
            .to_blob_with_type(callback.as_ref().unchecked_ref(), "image/png")
            .map_err(|error| js::host_error(&error))?;
        let png = receiver
            .await
            .map_err(|_| HostError::Cancelled)?
            .ok_or_else(|| HostError::Io("the frame could not be encoded".into()))?;
        let bytes = js::bytes_from_js(
            &wasm_bindgen_futures::JsFuture::from(png.array_buffer())
                .await
                .map_err(|error| js::host_error(&error))?,
        );
        Ok(Blob {
            name: format!("{}.png", source.name),
            mime: "image/png".into(),
            bytes,
        })
    }
    .await;
    let _ = web_sys::Url::revoke_object_url(&url);
    drawn
}

impl Media for WebMedia {
    fn font_resources(&self) -> HostFuture<Vec<Blob>> {
        let transport = self.transport.clone();
        Box::pin(async move { bundled_fonts(&transport).await })
    }

    fn video_thumbnail(&self, source: Blob) -> HostFuture<Blob> {
        Box::pin(thumbnail(source))
    }

    fn voice(&self, _command: VoiceCommand) -> HostFuture<()> {
        ready(Err(HostError::Unsupported))
    }

    /// No voice session ever starts, so the stream ends at once.
    fn voice_events(&self) -> HostStream<VoiceEvent> {
        Box::pin(futures::stream::empty())
    }

    fn screens(&self) -> HostFuture<Vec<Screen>> {
        ready((|| {
            let window = js::window()?;
            let screen = window.screen().map_err(|error| js::host_error(&error))?;
            let dimension = |value: Result<i32, _>| value.map(|value| value as f32).unwrap_or(0.0);
            Ok(vec![Screen {
                id: Handle(1),
                bounds: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: dimension(screen.width()),
                    height: dimension(screen.height()),
                },
                scale: window.device_pixel_ratio() as f32,
                primary: true,
            }])
        })())
    }

    fn capture_screen(&self, _region: Option<ScreenRegion>) -> HostFuture<Blob> {
        ready(Err(HostError::Unsupported))
    }
}

#[cfg(test)]
mod tests;
