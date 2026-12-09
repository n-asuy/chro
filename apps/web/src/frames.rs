//! Child surfaces as DOM frames: the document each surface kind loads, the
//! host shim that document starts with, and the one channel its messages
//! reach the host through.
//!
//! | Kind | Frame | Origin |
//! |---|---|---|
//! | Editor, Excalidraw, Pdf, Video, Audio | `srcdoc` built by browser-view with [`AssetSource::Served`], so bundles load from `/surfaces/` | the app's: relative `/rpc` reads carry the session cookie |
//! | Html (served file) | `src` under a preview capability the session grants, sandboxed | opaque: no cookie, no access to the app |
//! | Html (offline document) | `srcdoc` with the isolating CSP, sandboxed | opaque |
//! | Browser | none: the web client shows the browser as a stream view | |
//!
//! A frame's messages arrive as `message` events on the page's window. Only
//! events whose `source` is this frame's own window are taken, then sorted by
//! browser-view's [`SurfaceInbox`] into focus and Escape requests and content
//! messages, exactly as the desktop webview's IPC messages are. A same-origin
//! document posts strings through the shim's `window.ipc.postMessage`; a
//! served preview's bridge, which the server appends, posts objects, which
//! are taken as their JSON text.

use std::cell::Cell;
use std::rc::Rc;

use browser_view::documents::{
    AssetSource, WORKSPACE_FOCUS_SCRIPT, code_editor_html, drawing_html, isolated_html_document,
    media_html,
};
use browser_view::{NativeContentKind, SurfaceInbox};
use futures::channel::mpsc;
use ui_core::host::{
    HostError, Method, Request, SurfaceEvent, SurfaceKind, SurfaceSpec, Transport,
    validate_path_and_query,
};
use wasm_bindgen::{JsCast as _, JsValue};
use web_sys::HtmlIFrameElement;

use crate::js::{self, Listener};

/// What a sandboxed preview may do: run its scripts, submit forms, open
/// pop-ups and show modal prompts. Never `allow-same-origin`: a previewed
/// page must not reach the app or its cookie.
const PREVIEW_SANDBOX: &str = "allow-scripts allow-forms allow-popups allow-modals";
/// An offline preview's resource, as the desktop names it.
const OFFLINE_HTML_PREFIX: &str = "chro-offline-html:";
/// Asks the server to append its link bridge and annotation overlay to a
/// served preview document.
const PREVIEW_BRIDGE_QUERY: &str = "preview_bridge=1";

pub(crate) type EventSender = mpsc::UnboundedSender<Result<SurfaceEvent, HostError>>;

/// The script every host-built document runs first. It gives the document
/// the `window.ipc.postMessage` the viewer bundles and the focus script
/// already use on the desktop, delivering to the page that embeds it.
fn shim(opaque: bool) -> String {
    // An opaque document cannot name the app's origin; the page accepts its
    // messages by their source window, not by origin.
    let target = if opaque { "'*'" } else { "window.origin" };
    format!(
        "<script>window.ipc={{postMessage:function(message){{parent.postMessage(String(message),{target});}}}};\n{WORKSPACE_FOCUS_SCRIPT}</script>"
    )
}

/// `document` with the shim as its first script: right after `<head>`, or
/// after the leading CSP of an isolated document, which must stay first.
fn with_shim(document: &str, opaque: bool) -> String {
    let shim = shim(opaque);
    let at = document
        .find("<head>")
        .map(|head| head + "<head>".len())
        .or_else(|| {
            document
                .find("<meta http-equiv=\"Content-Security-Policy\"")
                .and_then(|meta| document[meta..].find('>').map(|end| meta + end + 1))
        })
        .unwrap_or(0);
    format!("{}{shim}{}", &document[..at], &document[at..])
}

/// The URL prefix of the asset root a served file belongs to, as the server
/// names roots: `/rpc/projects/<id>/asset/`, `/rpc/task-runs/<id>/asset/` or
/// `/rpc/filesystem/workspace-asset/<root>/`.
fn asset_root_prefix(path: &str) -> Option<usize> {
    let segments = path.split('/').collect::<Vec<_>>();
    let root_segments = match segments.as_slice() {
        ["", "rpc", "projects" | "task-runs", id, "asset", _, ..] if !id.is_empty() => 5,
        ["", "rpc", "filesystem", "workspace-asset", root, _, ..] if !root.is_empty() => 5,
        _ => return None,
    };
    Some(
        segments[..root_segments]
            .iter()
            .map(|segment| segment.len() + 1)
            .sum(),
    )
}

/// How a frame gets its document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FrameDocument {
    /// Markup the host built, loaded with `srcdoc`.
    Inline(String),
    /// A served page, loaded with `src`.
    Address(String),
}

/// The frame a surface shows, before it is placed in a window.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FramePlan {
    pub(crate) document: FrameDocument,
    /// Sandboxed with an opaque origin.
    pub(crate) opaque: bool,
    /// Run in the document each time it loads.
    pub(crate) init_script: Option<String>,
    /// The content's scale and rotation, applied each time it loads.
    pub(crate) transform: (f32, u16),
}

/// What the media documents' `chroSetTransform` makes of a scale and
/// rotation; other documents leave it undefined and are unchanged.
fn transform_script((scale, rotation_degrees): (f32, u16)) -> String {
    format!("window.chroSetTransform && window.chroSetTransform({scale}, {rotation_degrees});")
}

/// Runs `script` in `element`'s same-origin document.
fn evaluate(element: &HtmlIFrameElement, script: &str) -> Result<(), HostError> {
    let window = element.content_window().ok_or_else(|| {
        HostError::InvalidInput("a surface that has not been shown yet cannot run a script".into())
    })?;
    let evaluate: js_sys::Function = js_sys::Reflect::get(&window, &"eval".into())
        .ok()
        .and_then(|evaluate| evaluate.dyn_into().ok())
        .ok_or_else(|| HostError::Io("the frame has no script engine".into()))?;
    evaluate
        .call1(&window, &script.into())
        .map(drop)
        .map_err(|error| HostError::Io(js::error_message(&error)))
}

/// Plans the frame for `spec`, asking the server for a preview capability
/// when the surface previews a served file.
pub(crate) async fn plan(
    spec: &SurfaceSpec,
    transport: &dyn Transport,
) -> Result<FramePlan, HostError> {
    let transform = (spec.scale, spec.rotation_degrees);
    let inline = |document: String| FramePlan {
        document: FrameDocument::Inline(with_shim(&document, false)),
        opaque: false,
        init_script: spec.init_script.clone(),
        transform,
    };
    let sandboxed = |document: FrameDocument| {
        if spec.init_script.is_some() {
            return Err(HostError::InvalidInput(
                "a sandboxed preview runs no host script".into(),
            ));
        }
        Ok(FramePlan {
            document,
            opaque: true,
            init_script: None,
            transform,
        })
    };
    let served_path =
        |resource: &str| validate_path_and_query(resource).map(|()| resource.to_owned());
    match spec.kind {
        SurfaceKind::Browser => Err(HostError::Unsupported),
        SurfaceKind::Editor => Ok(inline(code_editor_html(
            AssetSource::Served,
            &spec.resource,
        ))),
        SurfaceKind::Excalidraw => Ok(inline(drawing_html(AssetSource::Served, &spec.resource))),
        SurfaceKind::Pdf | SurfaceKind::Video | SurfaceKind::Audio => {
            // A `srcdoc` document's location is `about:srcdoc`, which the PDF
            // viewer resolves its URL against; the app origin makes it whole.
            let path = format!("{}{}", js::window()?.origin(), served_path(&spec.resource)?);
            let kind = match spec.kind {
                SurfaceKind::Pdf => NativeContentKind::Pdf,
                SurfaceKind::Video => NativeContentKind::Video,
                _ => NativeContentKind::Audio,
            };
            let document = if kind == NativeContentKind::Audio {
                browser_view::documents::audio_html(&path)
            } else {
                media_html(AssetSource::Served, kind, &path)
            };
            Ok(inline(document))
        }
        SurfaceKind::Html => match spec.resource.strip_prefix(OFFLINE_HTML_PREFIX) {
            Some(html) => sandboxed(FrameDocument::Inline(with_shim(
                &isolated_html_document(html),
                true,
            ))),
            None => {
                let path = served_path(&spec.resource)?;
                let prefix = preview_prefix(&path, transport).await?;
                let root = asset_root_prefix(&path).expect("the server granted this root");
                let separator = if path.contains('?') { '&' } else { '?' };
                sandboxed(FrameDocument::Address(format!(
                    "{prefix}{}{separator}{PREVIEW_BRIDGE_QUERY}",
                    &path[root..]
                )))
            }
        },
    }
}

/// The capability prefix (`/rpc/preview/<capability>/`) under which the
/// sandboxed frame reads the asset root of `path` without the cookie.
async fn preview_prefix(path: &str, transport: &dyn Transport) -> Result<String, HostError> {
    let root = asset_root_prefix(path).ok_or_else(|| {
        HostError::InvalidInput(format!(
            "{path:?} is not a file the server serves for previews"
        ))
    })?;
    let body = serde_json::json!({ "asset_path": &path[..root] });
    let response = transport
        .request(Request {
            method: Method::Post,
            path_and_query: "/rpc/preview".into(),
            content_type: Some("application/json".into()),
            body: body.to_string().into_bytes(),
        })
        .await?;
    match response.status {
        200 => serde_json::from_slice::<serde_json::Value>(&response.body)
            .ok()
            .and_then(|grant| grant.get("prefix")?.as_str().map(str::to_owned))
            .ok_or_else(|| HostError::Io("the preview grant has no prefix".into())),
        401 | 403 => Err(HostError::Denied),
        status => Err(HostError::Io(format!(
            "the server refused a preview of {path:?} with HTTP {status}: {}",
            String::from_utf8_lossy(&response.body)
        ))),
    }
}

/// One surface's frame and the listeners that report it.
pub(crate) struct ChildFrame {
    element: HtmlIFrameElement,
    plan: FramePlan,
    /// The scale and rotation the next load applies.
    transform: Rc<Cell<(f32, u16)>>,
    _listeners: [Listener; 2],
}

impl ChildFrame {
    /// Makes the frame for `plan`, not yet in any document, reporting to
    /// `events`. Its document starts loading once it is placed.
    pub(crate) fn new(plan: FramePlan, events: EventSender) -> Result<Self, HostError> {
        let element: HtmlIFrameElement = js::document()?
            .create_element("iframe")
            .map_err(|error| js::host_error(&error))?
            .unchecked_into();
        let _ = element.set_attribute("style", "border:0;width:100%;height:100%;display:block");
        if plan.opaque {
            let _ = element.set_attribute("sandbox", PREVIEW_SANDBOX);
        }
        let ready = Rc::new(Cell::new(false));
        let transform = Rc::new(Cell::new(plan.transform));
        let on_load = Listener::new(&element, "load", {
            let events = events.clone();
            let element = element.clone();
            let transform = transform.clone();
            let init_script = plan.init_script.clone();
            let opaque = plan.opaque;
            move |_| {
                if !opaque {
                    let scripts = init_script.iter().cloned().chain(
                        (transform.get() != (1.0, 0)).then(|| transform_script(transform.get())),
                    );
                    for script in scripts {
                        if let Err(HostError::Io(error)) = evaluate(&element, &script) {
                            let _ = events.unbounded_send(Ok(SurfaceEvent::Error(error)));
                        }
                    }
                }
                if !ready.replace(true) {
                    let _ = events.unbounded_send(Ok(SurfaceEvent::Ready));
                }
            }
        })?;
        let inbox = SurfaceInbox::default();
        let page: web_sys::EventTarget = js::window()?.into();
        let on_message = Listener::new(&page, "message", {
            let element = element.clone();
            move |event| {
                let event: web_sys::MessageEvent = event.unchecked_into();
                let ours = match (element.content_window(), event.source()) {
                    (Some(window), Some(source)) => JsValue::from(window) == JsValue::from(source),
                    _ => false,
                };
                if !ours {
                    return;
                }
                let data = event.data();
                let Some(body) = data.as_string().or_else(|| {
                    js_sys::JSON::stringify(&data)
                        .ok()
                        .and_then(|text| text.as_string())
                }) else {
                    return;
                };
                inbox.receive(&body);
                let mut reports = Vec::new();
                if inbox.take_focus_request() {
                    reports.push(SurfaceEvent::Focused);
                }
                if inbox.take_escape_request() {
                    reports.push(SurfaceEvent::Escape);
                }
                reports.extend(inbox.take_messages().into_iter().map(SurfaceEvent::Message));
                for report in reports {
                    let _ = events.unbounded_send(Ok(report));
                }
            }
        })?;
        let frame = Self {
            element,
            plan,
            transform,
            _listeners: [on_load, on_message],
        };
        frame.load();
        Ok(frame)
    }

    fn load(&self) {
        match &self.plan.document {
            FrameDocument::Inline(markup) => self.element.set_srcdoc(markup),
            FrameDocument::Address(address) => self.element.set_src(address),
        }
    }

    pub(crate) fn element(&self) -> &HtmlIFrameElement {
        &self.element
    }

    /// Loads the document again: a fresh copy of the host's markup, or the
    /// served page again.
    pub(crate) fn reload(&self) {
        self.load();
    }

    /// Runs `script` in the frame's document, as the desktop evaluates a
    /// script in its webview. A sandboxed preview runs none of the host's.
    pub(crate) fn run_script(&self, script: &str) -> Result<(), HostError> {
        if self.plan.opaque {
            return Err(HostError::InvalidInput(
                "a sandboxed preview runs no host script".into(),
            ));
        }
        evaluate(&self.element, script)
    }

    /// Shows the content at `scale` turned by `rotation_degrees`, now if the
    /// document has loaded and on every later load. A sandboxed preview
    /// takes no host script, so it keeps its own presentation.
    pub(crate) fn transform(&self, scale: f32, rotation_degrees: u16) -> Result<(), HostError> {
        if !(scale.is_finite() && scale > 0.0) {
            return Err(HostError::InvalidInput(format!(
                "surface scale must be a positive number, not {scale}"
            )));
        }
        self.transform.set((scale, rotation_degrees));
        if self.plan.opaque || self.element.content_window().is_none() {
            return Ok(());
        }
        evaluate(&self.element, &transform_script((scale, rotation_degrees)))
    }
}

impl Drop for ChildFrame {
    fn drop(&mut self) {
        // Ends the document and anything it still plays or loads. Where the
        // element sits stays with whoever placed it (GPUI's native view).
        let _ = self.element.remove_attribute("srcdoc");
        self.element.set_src("about:blank");
    }
}

#[cfg(test)]
mod tests;
