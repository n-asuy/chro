//! Native child-webview lifecycle shared by browser and binary media panes.

#[cfg(any(target_os = "macos", target_os = "windows", test))]
mod protocol;

use std::cell::RefCell;
use std::rc::Rc;

#[cfg(target_os = "macos")]
use gpui::Focusable as _;
use gpui::{
    relative, AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId,
    LayoutId, Pixels, Style, Window,
};

#[cfg(any(target_os = "macos", target_os = "windows"))]
use self::protocol::{bearer_binary_response, editor_binary_request_url};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use crate::documents::{
    code_editor_html, drawing_html, editor_document_script, editor_document_url,
    html_preview_script, isolated_html_document, media_document_script, media_html,
    media_navigation_url, AssetSource, MediaKind, WORKSPACE_FOCUS_SCRIPT,
};
use crate::{NativeContentKind, NativeSurfaceRequest, SurfaceInbox};

#[cfg(target_os = "macos")]
const PLATFORM_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.2 Safari/605.1.15";
#[cfg(target_os = "windows")]
const PLATFORM_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/138.0.0.0 Safari/537.36 Edg/138.0.0.0";

/// SVG documents own zoom, including below 100%. A native pinch or page
/// zoom on top would scale the annotation layer and change the fit viewport.
#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn svg_preview(kind: NativeContentKind, url: &str) -> bool {
    kind == NativeContentKind::HtmlPreview
        && reqwest::Url::parse(url).is_ok_and(|url| {
            let svg = |path: &str| path.to_ascii_lowercase().ends_with(".svg");
            svg(url.path())
                || (url.path().ends_with("/binary-file")
                    && url
                        .query_pairs()
                        .any(|(key, path)| key == "relative_path" && svg(&path)))
        })
}

/// Native pinch belongs only to document-like visual surfaces. Excalidraw
/// owns its canvas zoom, and editors/media controls must keep their geometry.
#[cfg(any(target_os = "macos", test))]
fn allows_magnification(kind: NativeContentKind, url: &str) -> bool {
    !svg_preview(kind, url)
        && matches!(
            kind,
            NativeContentKind::Browser | NativeContentKind::HtmlPreview | NativeContentKind::Pdf
        )
}

/// A lazily created native web view shown as part of the GPUI element tree.
///
/// On macOS the WKWebView is handed to GPUI as a [`gpui::NativeView`]: GPUI
/// owns its frame, order and visibility, composites everything painted after
/// it above it, and hides it whenever a frame does not paint it. Windows has no
/// native-view compositing yet, so there the WebView2 child window is placed at
/// the bounds its element is laid out at, and hidden by the owner when its pane
/// is not shown or a modal surface covers it.
#[derive(Default)]
pub struct BrowserNativeView {
    mounted: bool,
    visible: bool,
    suppressed: bool,
    content_key: Option<(NativeContentKind, String)>,
    last_bounds: Option<(f32, f32, f32, f32)>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    last_transform: Option<(u32, u16)>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    last_script: Option<String>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    authenticated: bool,
    inbox: SurfaceInbox,
    last_error: Option<String>,
    /// GPUI's handle on the web view; dropped before the web view itself.
    #[cfg(target_os = "macos")]
    native: Option<gpui::NativeView>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    webview: Option<wry::WebView>,
}

/// The element that shows a [`BrowserNativeView`] at its laid-out bounds.
pub struct NativeSurface {
    view: Rc<RefCell<BrowserNativeView>>,
    request: NativeSurfaceRequest,
}

impl NativeSurface {
    pub fn new(view: Rc<RefCell<BrowserNativeView>>, request: NativeSurfaceRequest) -> Self {
        Self { view, request }
    }
}

impl Element for NativeSurface {
    /// The native view's own element, on platforms that composite one.
    type RequestLayoutState = Option<AnyElement>;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut view = self.view.borrow_mut();
        if let Err(error) = view.ensure(window, cx, &self.request) {
            tracing::warn!(kind = ?self.request.kind(), %error, "failed to show native content");
        }
        let mut child = view.element();
        drop(view);
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        let children = child
            .as_mut()
            .map(|child| child.request_layout(window, cx))
            .into_iter()
            .collect::<Vec<_>>();
        (window.request_layout(style, children, cx), child)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        child: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(child) = child {
            child.prepaint(window, cx);
        }
        if let Err(error) = self.view.borrow_mut().place(bounds) {
            tracing::warn!(kind = ?self.request.kind(), %error, "failed to place native content");
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        child: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(child) = child {
            child.paint(window, cx);
        }
    }
}

impl BrowserNativeView {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn take_error(&mut self) -> Option<String> {
        self.last_error.take()
    }

    pub fn take_escape_request(&self) -> bool {
        self.inbox.take_escape_request()
    }

    /// The element GPUI composites the web view through, where it does.
    fn element(&self) -> Option<AnyElement> {
        #[cfg(target_os = "macos")]
        {
            self.native.clone().map(gpui::IntoElement::into_any_element)
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    /// Drops the web view, and GPUI's handle on it first.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn detach(&mut self) {
        #[cfg(target_os = "macos")]
        self.native.take();
        self.webview.take();
        self.last_script = None;
        self.last_transform = None;
    }

    /// Mounts or updates the web view for `request`.
    fn ensure(
        &mut self,
        window: &mut Window,
        cx: &mut App,
        request: &NativeSurfaceRequest,
    ) -> Result<(), String> {
        let result = self.ensure_inner(window, cx, request);
        self.last_error = result.as_ref().err().cloned();
        result
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn ensure_inner(
        &mut self,
        window: &mut Window,
        cx: &mut App,
        request: &NativeSurfaceRequest,
    ) -> Result<(), String> {
        let kind = request.kind();
        let url = request.content();
        let authorization = request.authorization_value();
        let key = (kind, url.to_string());
        #[cfg(not(target_os = "macos"))]
        let _ = cx;

        // The editor's native host authorizes each binary request. No server
        // cookie or bearer credential is exposed to document JavaScript.
        let binary_base = if kind == NativeContentKind::Editor {
            serde_json::from_str::<serde_json::Value>(url)
                .ok()
                .and_then(|config| {
                    config
                        .get("documentUrl")
                        .filter(|value| !value.is_null())
                        .is_none()
                        .then(|| config["binaryUrl"].as_str().map(str::to_owned))
                        .flatten()
                })
        } else if matches!(
            kind,
            NativeContentKind::Pdf | NativeContentKind::Video | NativeContentKind::Audio
        ) && url.contains("/binary-file?")
        {
            Some(url.to_owned())
        } else {
            None
        };
        let bridged_url = binary_base.as_ref().map(|base| {
            if kind == NativeContentKind::Editor {
                let mut config: serde_json::Value =
                    serde_json::from_str(url).expect("validated editor config");
                config["binaryUrl"] = serde_json::json!("chro-file://localhost/");
                config.to_string()
            } else {
                let base = reqwest::Url::parse(base).expect("validated binary URL");
                let path = base
                    .query_pairs()
                    .find(|(key, _)| key == "relative_path")
                    .map(|(_, value)| value.into_owned())
                    .unwrap_or_default();
                let mut bridge = reqwest::Url::parse("chro-file://localhost/").expect("static URL");
                bridge.query_pairs_mut().append_pair("relative_path", &path);
                bridge.to_string()
            }
        });
        let content_url = bridged_url.as_deref().unwrap_or(url);
        let authenticated = authorization.is_some();
        if self.content_key.as_ref() != Some(&key)
            || self.webview.is_none()
            || self.authenticated != authenticated
        {
            self.detach();
            // An external file's bytes come through the authorized protocol
            // into an inline player; a workspace file opens on its own origin
            // and its player replaces the document.
            let media_builder = |media| {
                if binary_base.is_some() {
                    wry::WebViewBuilder::new().with_html(media_html(
                        AssetSource::Inline,
                        media,
                        content_url,
                    ))
                } else {
                    wry::WebViewBuilder::new()
                        .with_url(media_navigation_url(media, url))
                        .with_initialization_script(media_document_script(
                            AssetSource::Inline,
                            media,
                            url,
                        ))
                }
            };
            let builder = match kind {
                NativeContentKind::Browser => wry::WebViewBuilder::new()
                    .with_url(url)
                    .with_user_agent(PLATFORM_USER_AGENT),
                NativeContentKind::HtmlPreview => {
                    if let Some(html) = url.strip_prefix("chro-offline-html:") {
                        wry::WebViewBuilder::new()
                            .with_html(isolated_html_document(html))
                            .with_navigation_handler(|_| false)
                    } else {
                        wry::WebViewBuilder::new()
                            .with_url(url)
                            .with_initialization_script(html_preview_script())
                            .with_user_agent(PLATFORM_USER_AGENT)
                    }
                }
                NativeContentKind::Pdf => media_builder(MediaKind::Pdf),
                NativeContentKind::Video => media_builder(MediaKind::Video),
                NativeContentKind::Audio => media_builder(MediaKind::Audio),
                NativeContentKind::Editor => {
                    if let Some(document_url) = editor_document_url(content_url) {
                        wry::WebViewBuilder::new()
                            .with_url(&document_url)
                            .with_initialization_script(editor_document_script(
                                AssetSource::Inline,
                                content_url,
                            ))
                    } else {
                        wry::WebViewBuilder::new()
                            .with_html(code_editor_html(AssetSource::Inline, content_url))
                    }
                }
                NativeContentKind::Excalidraw => {
                    wry::WebViewBuilder::new().with_html(drawing_html(AssetSource::Inline, url))
                }
            };
            let builder = if let (Some(base), Some(authorization)) = (binary_base, authorization) {
                let authorization = authorization.to_owned();
                builder.with_asynchronous_custom_protocol(
                    "chro-file".into(),
                    move |_id, request, responder| {
                        let target = editor_binary_request_url(&base, &request.uri().to_string());
                        let authorization = authorization.clone();
                        std::thread::spawn(move || {
                            let response =
                                bearer_binary_response(target, &authorization, request.headers());
                            responder.respond(response);
                        });
                    },
                )
            } else {
                builder
            };
            let authorized_navigation = matches!(
                kind,
                NativeContentKind::HtmlPreview
                    | NativeContentKind::Editor
                    | NativeContentKind::Pdf
                    | NativeContentKind::Video
                    | NativeContentKind::Audio
            );
            let builder = if authorized_navigation {
                if let Some(authorization) = authorization {
                    let mut headers = wry::http::HeaderMap::new();
                    let authorization = wry::http::HeaderValue::from_str(authorization)
                        .map_err(|error| format!("invalid preview authorization: {error}"))?;
                    headers.insert(wry::http::header::AUTHORIZATION, authorization);
                    builder.with_headers(headers)
                } else {
                    builder
                }
            } else {
                builder
            }
            .with_focused(false)
            .with_bounds(wry_rect(self.last_bounds.unwrap_or_default()))
            .with_background_color(native_background_color(kind, url));
            let inbox = self.inbox.clone();
            let builder = builder
                .with_initialization_script(WORKSPACE_FOCUS_SCRIPT)
                .with_ipc_handler(move |request| inbox.receive(request.body()));
            let webview = builder
                .build_as_child(window)
                .map_err(|error| format!("create native webview: {error}"))?;
            #[cfg(target_os = "macos")]
            {
                use wry::WebViewExtMacOS as _;
                let native_view = webview.webview();
                // SAFETY: wry created this WKWebView on the window's main thread.
                unsafe {
                    native_view.setAllowsMagnification(allows_magnification(kind, url));
                }
                // GPUI takes the view into a container of its own, which
                // decides its frame, order and visibility.
                native_view.removeFromSuperview();
                let pointer = std::ptr::NonNull::from(&*native_view).cast();
                // SAFETY: `pointer` is the live WKWebView wry just created,
                // removed from the view hierarchy above. `self.webview` keeps
                // it alive at least as long as the handle, which is dropped
                // first, and nothing moves or resizes it but GPUI.
                let native = unsafe { gpui::NativeView::new(pointer, window, cx) }
                    .map_err(|error| format!("attach native webview: {error}"))?;
                let (r, g, b, a) = native_background_color(kind, url);
                native.set_background(
                    gpui::Rgba {
                        r: f32::from(r) / 255.0,
                        g: f32::from(g) / 255.0,
                        b: f32::from(b) / 255.0,
                        a: f32::from(a) / 255.0,
                    },
                    cx,
                );
                self.native = Some(native);
            }
            self.webview = Some(webview);
            self.content_key = Some(key);
            self.authenticated = authenticated;
            self.mounted = true;
            #[cfg(target_os = "windows")]
            {
                // The child window starts where its pane was last placed; the
                // next prepaint moves it to this frame's bounds.
                self.visible = true;
            }
        }
        let webview = self
            .webview
            .as_ref()
            .ok_or_else(|| "native webview was not created".to_string())?;
        let transform = (request.scale().to_bits(), request.rotation_degrees());
        if self.last_transform != Some(transform) {
            match kind {
                NativeContentKind::Pdf | NativeContentKind::Video => {
                    webview
                        .evaluate_script(&format!(
                            "window.chroSetTransform && window.chroSetTransform({}, {});",
                            request.scale().clamp(0.25, 5.0),
                            request.rotation_degrees() % 360
                        ))
                        .map_err(|error| format!("update native media transform: {error}"))?;
                    self.last_transform = Some(transform);
                }
                NativeContentKind::HtmlPreview if svg_preview(kind, url) => {
                    self.last_transform = Some(transform);
                }
                NativeContentKind::Browser | NativeContentKind::HtmlPreview => {
                    webview
                        .zoom(f64::from(request.scale().clamp(0.5, 3.0)))
                        .map_err(|error| format!("update native browser zoom: {error}"))?;
                    self.last_transform = Some(transform);
                }
                NativeContentKind::Excalidraw
                | NativeContentKind::Editor
                | NativeContentKind::Audio => {}
            }
        }
        if let Some(script) = request.script_source() {
            if self.last_script.as_deref() != Some(script) {
                webview
                    .evaluate_script(script)
                    .map_err(|error| format!("evaluate native webview script: {error}"))?;
                self.last_script = Some(script.to_owned());
            }
        }
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    fn ensure_inner(
        &mut self,
        _window: &mut Window,
        _cx: &mut App,
        request: &NativeSurfaceRequest,
    ) -> Result<(), String> {
        self.reject_unsupported(request)
    }

    /// Without a child-webview backend the request is remembered, so the
    /// navigation state survives, but the surface is never reported as
    /// mounted: callers would otherwise send content to a view that does not
    /// exist instead of keeping it for the first real mount.
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    fn reject_unsupported(&mut self, request: &NativeSurfaceRequest) -> Result<(), String> {
        self.content_key = Some((request.kind(), request.content().to_owned()));
        Err("native child webviews are unavailable on this platform".into())
    }

    /// Moves the view to the bounds its element was laid out at.
    ///
    /// GPUI places composited native views itself, so this only moves the
    /// WebView2 child window on Windows.
    fn place(&mut self, bounds: Bounds<Pixels>) -> Result<(), String> {
        let bounds = (
            f32::from(bounds.origin.x),
            f32::from(bounds.origin.y),
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
        );
        #[cfg(target_os = "windows")]
        if let Some(webview) = &self.webview {
            if self.last_bounds != Some(bounds) {
                webview
                    .set_bounds(wry_rect(bounds))
                    .map_err(|error| format!("resize native webview: {error}"))?;
            }
            // A suppressed view stays off screen even though its element is
            // still laid out: a modal surface covers the pane.
            let visible = !self.suppressed;
            if self.visible != visible {
                webview
                    .set_visible(visible)
                    .map_err(|error| format!("show native webview: {error}"))?;
                self.visible = visible;
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            self.visible = !self.suppressed;
        }
        self.last_bounds = Some(bounds);
        Ok(())
    }

    /// Shows or hides the view for a pane that is or is not on screen.
    ///
    /// On macOS GPUI shows the view exactly where a frame paints it, so this
    /// only records the state there. On Windows the child window has to be
    /// hidden explicitly.
    pub fn set_visible(&mut self, visible: bool) -> Result<(), String> {
        // Suppression outranks the caller: whoever asks for the view to be on
        // screen does not know that a modal surface is standing over its pane.
        let visible = visible && !self.suppressed;
        #[cfg(target_os = "windows")]
        if let Some(webview) = &self.webview {
            webview
                .set_visible(visible)
                .map_err(|error| format!("set native webview visibility: {error}"))?;
            // A hidden child window can keep keyboard focus; give it back to
            // the GPUI window so typing reaches the app again.
            if self.visible && !visible {
                webview
                    .focus_parent()
                    .map_err(|error| format!("release native webview focus: {error}"))?;
            }
        }
        self.visible = visible;
        Ok(())
    }

    /// Keeps the view off screen while a modal surface owns the window.
    ///
    /// Only Windows needs this: there the WebView2 child window sits above
    /// everything GPUI paints. On macOS the modal is painted after the view
    /// and GPUI composites it above. Releasing does not show the view; the
    /// next layout does, once it knows where the view belongs.
    pub fn set_suppressed(&mut self, suppressed: bool) -> Result<(), String> {
        if self.suppressed == suppressed {
            return Ok(());
        }
        self.suppressed = suppressed;
        if suppressed {
            self.set_visible(false)?;
        }
        Ok(())
    }

    /// Navigate an already-mounted browser without rebuilding its native
    /// child view. Before the first paint, storing the key makes `show` mount
    /// directly at the requested destination.
    pub fn navigate(&mut self, url: &str) -> Result<(), String> {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if let Some(webview) = &self.webview {
            webview
                .load_url(url)
                .map_err(|error| format!("navigate native webview: {error}"))?;
        }
        self.content_key = Some((NativeContentKind::Browser, url.to_string()));
        Ok(())
    }

    pub fn reload(&mut self) -> Result<(), String> {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if let Some(webview) = &self.webview {
            webview
                .reload()
                .map_err(|error| format!("reload native webview: {error}"))?;
        }
        Ok(())
    }

    /// Gives keyboard input to the web view.
    pub fn focus(&self, window: &mut Window, cx: &mut App) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        if let Some(native) = &self.native {
            // GPUI hands the view first responder when its handle is focused,
            // and takes it back when another handle is.
            window.focus(&native.focus_handle(cx), cx);
        }
        #[cfg(target_os = "windows")]
        if let Some(webview) = &self.webview {
            window.blur(cx);
            webview
                .focus()
                .map_err(|error| format!("focus native webview: {error}"))?;
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let _ = (window, cx);
        Ok(())
    }

    /// Execute a command exposed by one of the bundled editor surfaces.
    pub fn evaluate_script(&self, script: &str) -> Result<(), String> {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if let Some(webview) = &self.webview {
            webview
                .evaluate_script(script)
                .map_err(|error| format!("evaluate native webview script: {error}"))?;
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let _ = script;
        Ok(())
    }

    pub fn current_url(&self) -> Option<String> {
        #[cfg(target_os = "macos")]
        if let Some(webview) = &self.webview {
            // Avoid wry 0.55.1's `url()` wrapper: `url_from_webview` calls
            // `webview.URL().unwrap()` and `url_obj.absoluteString().unwrap()`,
            // panicking when WKWebView has no URL yet (e.g. right after opening
            // a browser tab or during a failed provisional load).
            use wry::WebViewExtMacOS as _;
            let native = webview.webview();
            // SAFETY: wry created this WKWebView on the window's main thread.
            let url = unsafe { native.URL() }?;
            let absolute = url.absoluteString()?;
            return Some(absolute.to_string());
        }
        #[cfg(target_os = "windows")]
        if let Some(webview) = &self.webview {
            return webview.url().ok();
        }
        self.content_key.as_ref().map(|(_, url)| url.clone())
    }

    /// A pointer press inside a child view must focus its owning workspace pane.
    pub fn take_focus_request(&self) -> bool {
        self.inbox.take_focus_request()
    }

    pub fn take_ipc_messages(&mut self) -> Vec<String> {
        self.inbox.take_messages()
    }

    pub fn is_mounted(&self) -> bool {
        self.mounted
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// What the last frame drawn in `window` left visible of the web view,
    /// where GPUI composites it as a native view (macOS): empty before the
    /// view is attached. `None` where the web view is a child window GPUI
    /// does not composite.
    pub fn visible_region(&self, window: &Window) -> Option<Vec<Bounds<Pixels>>> {
        #[cfg(target_os = "macos")]
        {
            Some(
                self.native
                    .as_ref()
                    .map(|native| native.visible_region(window))
                    .unwrap_or_default(),
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = window;
            None
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn wry_rect(bounds: (f32, f32, f32, f32)) -> wry::Rect {
    wry::Rect {
        position: wry::dpi::LogicalPosition::new(f64::from(bounds.0), f64::from(bounds.1)).into(),
        size: wry::dpi::LogicalSize::new(f64::from(bounds.2), f64::from(bounds.3)).into(),
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn native_background_color(kind: NativeContentKind, content: &str) -> (u8, u8, u8, u8) {
    match kind {
        NativeContentKind::Pdf | NativeContentKind::Video | NativeContentKind::Audio => {
            (18, 19, 23, 255)
        }
        NativeContentKind::Editor
            if serde_json::from_str::<serde_json::Value>(content)
                .ok()
                .and_then(|value| value.get("dark").and_then(serde_json::Value::as_bool))
                .unwrap_or(false) =>
        {
            (30, 30, 30, 255)
        }
        NativeContentKind::Browser
        | NativeContentKind::HtmlPreview
        | NativeContentKind::Editor
        | NativeContentKind::Excalidraw => (255, 255, 255, 255),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_owns_pinch_for_assets_and_external_files_only() {
        for url in [
            "http://local/asset/big%20map.SVG?_r=1&preview_bridge=native",
            "http://local/rpc/projects/id/binary-file?relative_path=%2Ftmp%2Fmap.svg",
        ] {
            assert!(!allows_magnification(NativeContentKind::HtmlPreview, url));
            assert!(allows_magnification(NativeContentKind::Browser, url));
        }
        assert!(allows_magnification(
            NativeContentKind::HtmlPreview,
            "http://local/asset/index.html?relative_path=map.svg"
        ));
    }

    #[test]
    fn native_pinch_is_limited_to_browser_html_and_pdf() {
        for kind in [
            NativeContentKind::Browser,
            NativeContentKind::HtmlPreview,
            NativeContentKind::Pdf,
        ] {
            assert!(
                allows_magnification(kind, "https://host/file.html"),
                "{kind:?}"
            );
        }
        for kind in [
            NativeContentKind::Excalidraw,
            NativeContentKind::Editor,
            NativeContentKind::Video,
            NativeContentKind::Audio,
        ] {
            assert!(
                !allows_magnification(kind, "https://host/file.html"),
                "{kind:?}"
            );
        }
    }

    /// The pane behind a modal surface keeps painting, so the view has to stay
    /// hidden on its own account until the frame that owns it says otherwise.
    #[test]
    fn suppression_outlives_the_paint_that_would_show_the_view_again() {
        let mut view = BrowserNativeView::new();
        view.set_visible(true).unwrap();
        assert!(view.is_visible());

        view.set_suppressed(true).unwrap();
        assert!(!view.is_visible());
        // What a painting canvas would do.
        view.set_visible(true).unwrap();
        assert!(
            !view.is_visible(),
            "a suppressed view must not be shown by its own paint pass"
        );

        // Releasing leaves it hidden: the next paint places and shows it.
        view.set_suppressed(false).unwrap();
        assert!(!view.is_visible());
    }

    #[test]
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    fn an_unsupported_platform_never_reports_a_mounted_surface() {
        let mut view = BrowserNativeView::new();
        let request = NativeSurfaceRequest::new(NativeContentKind::Editor, r#"{"content":""}"#);
        assert!(view.reject_unsupported(&request).is_err());
        assert!(!view.is_mounted());
        assert_eq!(view.current_url().as_deref(), Some(r#"{"content":""}"#));
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn native_background_matches_the_content_surface() {
        assert_eq!(
            native_background_color(NativeContentKind::HtmlPreview, "unused"),
            (255, 255, 255, 255)
        );
        assert_eq!(
            native_background_color(NativeContentKind::Editor, r#"{"dark":false}"#),
            (255, 255, 255, 255)
        );
        assert_eq!(
            native_background_color(NativeContentKind::Editor, r#"{"dark":true}"#),
            (30, 30, 30, 255)
        );
    }
}
