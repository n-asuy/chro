//! Desktop child surfaces: the platform webview behind browser, preview,
//! media, editor and drawing panes. Shared UI creates, frames, commands and
//! destroys them through [`ui_core::host::Surfaces`] and puts them into the
//! element tree through [`browser_view::SurfaceMount`].
//!
//! Each surface is a [`BrowserNativeView`], the existing native webview path:
//! the platform view is created the first time its element is laid out, GPUI
//! composites it on macOS, and the WebView2 child window is positioned at its
//! element's bounds on Windows. The backend credential for content the
//! backend serves is looked up here, so shared UI never holds it.
//!
//! A surface belongs to the window its adapter was made for; its owner
//! destroys it before that window closes. Handles are never reused, so a
//! destroyed handle stays stale for good.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use browser_view::{
    BrowserNativeView, NativeContentKind, NativeSurface, NativeSurfaceRequest, SurfaceMount,
};
use futures::channel::mpsc;
use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext as _, AsyncApp, Bounds, Element, ElementId,
    GlobalElementId, InspectorElementId, IntoElement, LayoutId, Pixels, Window,
};
use ui_core::host::{
    Capability, Handle, HostError, HostFuture, HostStream, Rect, SurfaceCommand, SurfaceEvent,
    SurfaceFrame, SurfaceKind, SurfaceSpec, Surfaces,
};

/// Whether this platform can show a webview as a child of a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SurfaceBackend {
    /// WKWebView on macOS, WebView2 on Windows.
    Webview,
    /// No child-webview backend; every surface operation is unsupported.
    Unavailable,
}

impl SurfaceBackend {
    /// The backend [`BrowserNativeView`] has on the platform this build runs on.
    pub(crate) fn for_platform() -> Self {
        if cfg!(any(target_os = "macos", target_os = "windows")) {
            Self::Webview
        } else {
            Self::Unavailable
        }
    }
}

/// The surfaces of one window, usable both as the host's
/// [`Surfaces`] and as the workspace's [`SurfaceMount`].
/// The ready backend's origin, `None` while the backend is not ready.
pub(crate) type BackendOrigin = Rc<dyn Fn() -> Option<String>>;

#[derive(Clone)]
pub(crate) struct DesktopSurfaces {
    app: AsyncApp,
    window: AnyWindowHandle,
    registry: Rc<Registry>,
}

struct Registry {
    backend: SurfaceBackend,
    origin: BackendOrigin,
    last: Cell<u64>,
    live: RefCell<HashMap<u64, Rc<Surface>>>,
}

struct Surface {
    kind: SurfaceKind,
    view: Rc<RefCell<BrowserNativeView>>,
    /// What the element asks the view to show on its next layout.
    request: RefCell<NativeSurfaceRequest>,
    events: mpsc::UnboundedSender<Result<SurfaceEvent, HostError>>,
    /// Set by the owner's frames; frames reported by the element carry it on.
    suppressed: Cell<bool>,
    ready: Cell<bool>,
    last_url: RefCell<Option<String>>,
    last_error: RefCell<Option<String>>,
}

impl DesktopSurfaces {
    /// Server-relative resources resolve against `origin`, the backend the
    /// process supervises.
    pub(crate) fn new(
        app: AsyncApp,
        window: AnyWindowHandle,
        backend: SurfaceBackend,
        origin: BackendOrigin,
    ) -> Self {
        Self {
            app,
            window,
            registry: Rc::new(Registry {
                backend,
                origin,
                last: Cell::new(0),
                live: RefCell::default(),
            }),
        }
    }

    /// What this adapter supports.
    pub(crate) fn capabilities(&self) -> Vec<Capability> {
        match self.registry.backend {
            SurfaceBackend::Webview => vec![Capability::ChildSurface],
            SurfaceBackend::Unavailable => Vec::new(),
        }
    }
}

fn ready<T: 'static>(result: Result<T, HostError>) -> HostFuture<T> {
    Box::pin(futures::future::ready(result))
}

fn platform_error(error: String) -> HostError {
    HostError::Io(error)
}

fn content_kind(kind: SurfaceKind) -> NativeContentKind {
    match kind {
        SurfaceKind::Browser => NativeContentKind::Browser,
        SurfaceKind::Html => NativeContentKind::HtmlPreview,
        SurfaceKind::Pdf => NativeContentKind::Pdf,
        SurfaceKind::Video => NativeContentKind::Video,
        SurfaceKind::Audio => NativeContentKind::Audio,
        SurfaceKind::Editor => NativeContentKind::Editor,
        SurfaceKind::Excalidraw => NativeContentKind::Excalidraw,
    }
}

/// `resource` with server-relative backend paths made absolute against
/// `origin`: the resource itself for backend content, and an editor
/// configuration's document and binary URLs. Browser pages and absolute or
/// scheme-relative URLs are left as they are.
fn resolve_resource(kind: SurfaceKind, resource: &str, origin: Option<&str>) -> String {
    fn absolute(path: &str, origin: Option<&str>) -> Option<String> {
        let origin = origin?;
        (path.starts_with('/') && !path.starts_with("//"))
            .then(|| format!("{}{path}", origin.trim_end_matches('/')))
    }
    match kind {
        SurfaceKind::Browser => resource.to_owned(),
        SurfaceKind::Editor => {
            let Ok(mut config) = serde_json::from_str::<serde_json::Value>(resource) else {
                return resource.to_owned();
            };
            for key in ["documentUrl", "binaryUrl"] {
                if let Some(url) = config
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .and_then(|path| absolute(path, origin))
                {
                    config[key] = serde_json::Value::String(url);
                }
            }
            config.to_string()
        }
        // Native previews install their own IPC scripts. Ask for a document
        // without the scripts the server appends for embedded frames.
        SurfaceKind::Html => absolute(resource, origin)
            .map(|url| {
                let separator = if url.contains('?') { '&' } else { '?' };
                format!("{url}{separator}preview_bridge=native")
            })
            .unwrap_or_else(|| resource.to_owned()),
        SurfaceKind::Pdf | SurfaceKind::Video | SurfaceKind::Audio | SurfaceKind::Excalidraw => {
            absolute(resource, origin).unwrap_or_else(|| resource.to_owned())
        }
    }
}

/// The backend credential for `resource`, when the backend serves it. A
/// browser page never receives one. An editor resource is its configuration;
/// its document or binary URL decides.
fn credential(kind: NativeContentKind, resource: &str) -> Option<String> {
    match kind {
        NativeContentKind::Browser => None,
        NativeContentKind::Editor => {
            let config = serde_json::from_str::<serde_json::Value>(resource).ok()?;
            ["documentUrl", "binaryUrl"]
                .into_iter()
                .filter_map(|key| config.get(key).and_then(serde_json::Value::as_str))
                .find_map(backend_client::auth::authorization_for_url)
        }
        NativeContentKind::HtmlPreview
        | NativeContentKind::Pdf
        | NativeContentKind::Video
        | NativeContentKind::Audio
        | NativeContentKind::Excalidraw => backend_client::auth::authorization_for_url(resource),
    }
}

/// The request that shows `content` of `kind` with these presentation
/// options and the credential its origin needs.
fn request(
    kind: NativeContentKind,
    content: String,
    scale: f32,
    rotation_degrees: u16,
    script: Option<&str>,
) -> NativeSurfaceRequest {
    let authorization = credential(kind, &content);
    let request = NativeSurfaceRequest::new(kind, content)
        .authorization(authorization)
        .transform(scale, rotation_degrees);
    match script {
        Some(script) => request.script(script),
        None => request,
    }
}

impl Registry {
    /// The live surface `id`, or why there is none.
    fn surface(&self, id: Handle) -> Result<Rc<Surface>, HostError> {
        if self.backend == SurfaceBackend::Unavailable {
            return Err(HostError::Unsupported);
        }
        self.live
            .borrow()
            .get(&id.0)
            .cloned()
            .ok_or(HostError::StaleHandle(id))
    }

    fn create(&self, spec: SurfaceSpec) -> Result<(Handle, HostStream<SurfaceEvent>), HostError> {
        if self.backend == SurfaceBackend::Unavailable {
            return Err(HostError::Unsupported);
        }
        if !(spec.scale.is_finite() && spec.scale > 0.0) {
            return Err(HostError::InvalidInput(format!(
                "surface scale must be a positive number, not {}",
                spec.scale
            )));
        }
        let resource = resolve_resource(spec.kind, &spec.resource, (self.origin)().as_deref());
        let request = request(
            content_kind(spec.kind),
            resource,
            spec.scale,
            spec.rotation_degrees,
            spec.init_script.as_deref(),
        );
        let id = Handle(self.last.get() + 1);
        self.last.set(id.0);
        let (events, receiver) = mpsc::unbounded();
        self.live.borrow_mut().insert(
            id.0,
            Rc::new(Surface {
                kind: spec.kind,
                view: Rc::new(RefCell::new(BrowserNativeView::new())),
                request: RefCell::new(request),
                events,
                suppressed: Cell::new(false),
                ready: Cell::new(false),
                last_url: RefCell::default(),
                last_error: RefCell::default(),
            }),
        );
        Ok((id, Box::pin(receiver)))
    }

    /// Applies a frame. GPUI orders and positions the native view itself
    /// (and on Windows its element places the child window), so a frame
    /// decides suppression and hides a view its owner does not show.
    fn frame(&self, id: Handle, frame: SurfaceFrame) -> Result<(), HostError> {
        let surface = self.surface(id)?;
        let mut view = surface.view.borrow_mut();
        view.set_suppressed(frame.suppressed)
            .map_err(platform_error)?;
        surface.suppressed.set(frame.suppressed);
        if !frame.visible {
            view.set_visible(false).map_err(platform_error)?;
        }
        Ok(())
    }

    /// Runs every command but focus, which needs the window.
    fn command(&self, id: Handle, command: SurfaceCommand) -> Result<(), HostError> {
        let surface = self.surface(id)?;
        match command {
            SurfaceCommand::Navigate(url) => {
                surface.require_browser("navigate")?;
                surface
                    .view
                    .borrow_mut()
                    .navigate(&url)
                    .map_err(platform_error)?;
                // The element keeps showing the new destination instead of
                // rebuilding the view at the old one.
                let mut current = surface.request.borrow_mut();
                let next = request(
                    current.kind(),
                    url,
                    current.scale(),
                    current.rotation_degrees(),
                    current.script_source(),
                );
                *current = next;
                Ok(())
            }
            SurfaceCommand::Transform {
                scale,
                rotation_degrees,
            } => {
                if !(scale.is_finite() && scale > 0.0) {
                    return Err(HostError::InvalidInput(format!(
                        "surface scale must be a positive number, not {scale}"
                    )));
                }
                // The element applies it to the view on its next layout.
                let mut current = surface.request.borrow_mut();
                let next = request(
                    current.kind(),
                    current.content().to_owned(),
                    scale,
                    rotation_degrees,
                    current.script_source(),
                );
                *current = next;
                Ok(())
            }
            SurfaceCommand::Back => surface.history("history.back();"),
            SurfaceCommand::Forward => surface.history("history.forward();"),
            // An unmounted view loads its content fresh when it mounts.
            SurfaceCommand::Reload => surface.view.borrow_mut().reload().map_err(platform_error),
            SurfaceCommand::Script(script) => {
                surface.require_mounted("run a script")?;
                surface
                    .view
                    .borrow()
                    .evaluate_script(&script)
                    .map_err(platform_error)
            }
            SurfaceCommand::Focus => Err(HostError::InvalidInput(
                "focus is given through the window".into(),
            )),
        }
    }

    fn focus(&self, id: Handle, window: &mut Window, cx: &mut App) -> Result<(), HostError> {
        let surface = self.surface(id)?;
        surface.require_mounted("take keyboard focus")?;
        let view = surface.view.borrow();
        view.focus(window, cx).map_err(platform_error)
    }

    fn destroy(&self, id: Handle) -> Result<(), HostError> {
        self.surface(id)?;
        let Some(surface) = self.live.borrow_mut().remove(&id.0) else {
            return Err(HostError::StaleHandle(id));
        };
        // An element of the frame on screen can outlive this call; the view
        // is hidden and its stream ends now, not when that frame is dropped.
        surface.events.close_channel();
        let hidden = surface.view.borrow_mut().set_visible(false);
        hidden.map_err(platform_error)
    }
}

impl Surface {
    fn require_browser(&self, operation: &str) -> Result<(), HostError> {
        if self.kind == SurfaceKind::Browser {
            Ok(())
        } else {
            Err(HostError::InvalidInput(format!(
                "only a browser surface can {operation}"
            )))
        }
    }

    /// The platform view exists only after the element's first layout.
    fn require_mounted(&self, operation: &str) -> Result<(), HostError> {
        if self.view.borrow().is_mounted() {
            Ok(())
        } else {
            Err(HostError::InvalidInput(format!(
                "a surface that has not been shown yet cannot {operation}"
            )))
        }
    }

    fn history(&self, script: &str) -> Result<(), HostError> {
        self.require_browser("move through its history")?;
        self.require_mounted("move through its history")?;
        self.view
            .borrow()
            .evaluate_script(script)
            .map_err(platform_error)
    }

    /// Forwards what the view reported since the last frame: the first
    /// successful mount, a new error, a focus or Escape request, content
    /// messages in order and, for a browser, a changed address.
    fn publish(&self) {
        let mut view = self.view.borrow_mut();
        let mut events = Vec::new();
        if view.is_mounted() && !self.ready.replace(true) {
            events.push(SurfaceEvent::Ready);
        }
        let error = view.take_error();
        if error.is_some() && *self.last_error.borrow() != error {
            events.extend(error.clone().map(SurfaceEvent::Error));
        }
        *self.last_error.borrow_mut() = error;
        if view.take_focus_request() {
            events.push(SurfaceEvent::Focused);
        }
        if view.take_escape_request() {
            events.push(SurfaceEvent::Escape);
        }
        events.extend(
            view.take_ipc_messages()
                .into_iter()
                .map(SurfaceEvent::Message),
        );
        if self.kind == SurfaceKind::Browser {
            let url = view.current_url();
            if url.is_some() && *self.last_url.borrow() != url {
                events.extend(url.clone().map(SurfaceEvent::Url));
                *self.last_url.borrow_mut() = url;
            }
        }
        drop(view);
        for event in events {
            // A receiver that is gone no longer wants events.
            let _ = self.events.unbounded_send(Ok(event));
        }
    }
}

impl Surfaces for DesktopSurfaces {
    fn create_surface(&self, spec: SurfaceSpec) -> HostFuture<(Handle, HostStream<SurfaceEvent>)> {
        ready(self.registry.create(spec))
    }

    fn surface_frame(&self, id: Handle, frame: SurfaceFrame) -> Result<(), HostError> {
        self.registry.frame(id, frame)
    }

    fn surface_command(&self, id: Handle, command: SurfaceCommand) -> HostFuture<()> {
        if command != SurfaceCommand::Focus {
            return ready(self.registry.command(id, command));
        }
        // Focus runs when the future is polled, outside whatever update
        // issued it, because it updates the window.
        let mut app = self.app.clone();
        let window = self.window;
        let registry = self.registry.clone();
        Box::pin(async move {
            app.update_window(window, |_, window, cx| registry.focus(id, window, cx))
                .map_err(|error| HostError::Io(format!("{error:#}")))?
        })
    }

    fn destroy_surface(&self, id: Handle) -> HostFuture<()> {
        ready(self.registry.destroy(id))
    }
}

impl SurfaceMount for DesktopSurfaces {
    fn element(&self, id: Handle) -> AnyElement {
        let Ok(surface) = self.registry.surface(id) else {
            return gpui::Empty.into_any_element();
        };
        let request = surface.request.borrow().clone();
        MountedSurface {
            inner: NativeSurface::new(surface.view.clone(), request),
            registry: self.registry.clone(),
            surface,
            handle: id,
        }
        .into_any_element()
    }

    fn focus(&self, id: Handle, window: &mut Window, cx: &mut App) -> Result<(), HostError> {
        self.registry.focus(id, window, cx)
    }

    fn visible_region(&self, id: Handle, window: &Window) -> Option<Vec<Bounds<Pixels>>> {
        let surface = self.registry.surface(id).ok()?;
        let region = surface.view.borrow().visible_region(window);
        region
    }
}

/// The element of one live surface: the native webview element, which
/// creates and places the view, plus the frame report and event pump the
/// host contract asks of a mount.
struct MountedSurface {
    inner: NativeSurface,
    registry: Rc<Registry>,
    surface: Rc<Surface>,
    handle: Handle,
}

fn rect(bounds: Bounds<Pixels>) -> Rect {
    Rect {
        x: f32::from(bounds.origin.x),
        y: f32::from(bounds.origin.y),
        width: f32::from(bounds.size.width),
        height: f32::from(bounds.size.height),
    }
}

impl Element for MountedSurface {
    type RequestLayoutState = <NativeSurface as Element>::RequestLayoutState;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.inner.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner
            .prepaint(id, inspector_id, bounds, state, window, cx);
        let frame = SurfaceFrame {
            bounds: rect(bounds),
            clip: rect(bounds.intersect(&window.content_mask().bounds)),
            z_index: 0,
            visible: true,
            suppressed: self.surface.suppressed.get(),
            device_scale: window.scale_factor(),
        };
        if let Err(error) = self.registry.frame(self.handle, frame) {
            tracing::warn!(handle = self.handle.0, %error, "failed to frame a surface");
        }
        self.surface.publish();
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner
            .paint(id, inspector_id, bounds, state, prepaint, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use futures::{executor::block_on, StreamExt as _};
    use gpui::TestAppContext;
    use ui_core::host::contract_tests;

    use super::*;

    fn spec(kind: SurfaceKind, resource: &str) -> SurfaceSpec {
        SurfaceSpec {
            kind,
            resource: resource.into(),
            init_script: None,
            scale: 1.0,
            rotation_degrees: 0,
        }
    }

    fn frame() -> SurfaceFrame {
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: 400.0,
            height: 300.0,
        };
        SurfaceFrame {
            bounds: rect,
            clip: rect,
            z_index: 0,
            visible: true,
            suppressed: false,
            device_scale: 2.0,
        }
    }

    fn surfaces(cx: &mut TestAppContext, backend: SurfaceBackend) -> DesktopSurfaces {
        let window = cx.add_window(|_, _| gpui::EmptyView);
        DesktopSurfaces::new(
            cx.to_async(),
            window.into(),
            backend,
            Rc::new(|| Some("http://127.0.0.1:4310".to_owned())),
        )
    }

    #[test]
    fn server_relative_resources_resolve_against_the_backend_origin() {
        let origin = Some("http://127.0.0.1:4310/".to_owned());
        assert_eq!(
            resolve_resource(
                SurfaceKind::Html,
                "/rpc/assets/a/index.html?_r=2",
                origin.as_deref()
            ),
            "http://127.0.0.1:4310/rpc/assets/a/index.html?_r=2&preview_bridge=native"
        );
        assert_eq!(
            resolve_resource(SurfaceKind::Html, "/rpc/assets/map.svg", origin.as_deref()),
            "http://127.0.0.1:4310/rpc/assets/map.svg?preview_bridge=native"
        );
        assert_eq!(
            resolve_resource(
                SurfaceKind::Browser,
                "/not-a-backend-path",
                origin.as_deref()
            ),
            "/not-a-backend-path"
        );
        assert_eq!(
            resolve_resource(
                SurfaceKind::Html,
                "https://example.test/",
                origin.as_deref()
            ),
            "https://example.test/"
        );
        assert_eq!(
            resolve_resource(SurfaceKind::Pdf, "//example.test/a.pdf", origin.as_deref()),
            "//example.test/a.pdf"
        );
        let editor = resolve_resource(
            SurfaceKind::Editor,
            r#"{"content":"x","binaryUrl":"/rpc/binary?relative_path=a","documentUrl":null}"#,
            origin.as_deref(),
        );
        let editor: serde_json::Value = serde_json::from_str(&editor).unwrap();
        assert_eq!(
            editor["binaryUrl"],
            "http://127.0.0.1:4310/rpc/binary?relative_path=a"
        );
        assert!(editor["documentUrl"].is_null());
        assert_eq!(editor["content"], "x");
        assert_eq!(
            resolve_resource(SurfaceKind::Html, "/rpc/assets/a", None),
            "/rpc/assets/a",
            "without a ready backend a relative resource stays relative and loads nothing"
        );
    }

    #[gpui::test]
    fn a_transform_changes_scale_and_rotation_in_place(cx: &mut TestAppContext) {
        let surfaces = surfaces(cx, SurfaceBackend::Webview);
        let (id, _events) = block_on(surfaces.create_surface(spec(SurfaceKind::Pdf, "/rpc/a.pdf")))
            .expect("create");
        assert_eq!(
            block_on(surfaces.surface_command(
                id,
                SurfaceCommand::Transform {
                    scale: 2.0,
                    rotation_degrees: 90
                }
            )),
            Ok(())
        );
        let surface = surfaces.registry.surface(id).unwrap();
        let request = surface.request.borrow();
        assert_eq!((request.scale(), request.rotation_degrees()), (2.0, 90));
        assert_eq!(request.content(), "http://127.0.0.1:4310/rpc/a.pdf");
        drop(request);
        assert!(matches!(
            block_on(surfaces.surface_command(
                id,
                SurfaceCommand::Transform {
                    scale: 0.0,
                    rotation_degrees: 0
                }
            )),
            Err(HostError::InvalidInput(_))
        ));
    }

    fn mount_focus(
        cx: &mut TestAppContext,
        surfaces: &DesktopSurfaces,
        id: Handle,
    ) -> Result<(), HostError> {
        let mount: Rc<dyn SurfaceMount> = Rc::new(surfaces.clone());
        cx.update_window(surfaces.window, |_, window, cx| mount.focus(id, window, cx))
            .unwrap()
    }

    /// Every operation that can fail for `id`, mount focus included.
    fn every_operation(
        cx: &mut TestAppContext,
        surfaces: &DesktopSurfaces,
        id: Handle,
    ) -> Vec<Result<(), HostError>> {
        vec![
            surfaces.surface_frame(id, frame()),
            block_on(surfaces.surface_command(id, SurfaceCommand::Navigate("about:blank".into()))),
            block_on(surfaces.surface_command(id, SurfaceCommand::Reload)),
            block_on(surfaces.surface_command(id, SurfaceCommand::Script("1".into()))),
            block_on(surfaces.surface_command(id, SurfaceCommand::Focus)),
            mount_focus(cx, surfaces, id),
            block_on(surfaces.destroy_surface(id)),
        ]
    }

    #[gpui::test]
    fn a_platform_without_a_surface_backend_never_mounts_a_surface(cx: &mut TestAppContext) {
        let surfaces = surfaces(cx, SurfaceBackend::Unavailable);
        let capabilities = surfaces.capabilities();
        assert!(capabilities.is_empty());
        futures::executor::block_on(contract_tests::surfaces_respect_capabilities(
            &surfaces,
            &capabilities,
            spec(SurfaceKind::Browser, "https://example.com/"),
        ));
        for result in every_operation(cx, &surfaces, Handle(1)) {
            assert_eq!(result, Err(HostError::Unsupported));
        }
    }

    #[gpui::test]
    fn unknown_and_destroyed_handles_are_stale_and_never_reused(cx: &mut TestAppContext) {
        let surfaces = surfaces(cx, SurfaceBackend::Webview);
        assert_eq!(surfaces.capabilities(), vec![Capability::ChildSurface]);

        let never_issued = Handle(u64::MAX);
        for result in every_operation(cx, &surfaces, never_issued) {
            assert_eq!(result, Err(HostError::StaleHandle(never_issued)));
        }

        let (first, mut events) =
            block_on(surfaces.create_surface(spec(SurfaceKind::Html, "about:blank")))
                .expect("create");
        assert_eq!(surfaces.surface_frame(first, frame()), Ok(()));
        assert_eq!(block_on(surfaces.destroy_surface(first)), Ok(()));
        assert!(
            block_on(events.next()).is_none(),
            "destroying a surface ends its event stream"
        );
        for result in every_operation(cx, &surfaces, first) {
            assert_eq!(result, Err(HostError::StaleHandle(first)));
        }

        let (second, _events) =
            block_on(surfaces.create_surface(spec(SurfaceKind::Html, "about:blank")))
                .expect("create again");
        assert!(second.0 > first.0, "handles are monotonic and never reused");
        assert_eq!(block_on(surfaces.destroy_surface(second)), Ok(()));
    }

    /// The platform view exists only after the first layout, so nothing may
    /// claim to have focused it or run a script in it before that.
    #[gpui::test]
    fn a_surface_that_was_never_shown_cannot_take_focus_or_run_scripts(cx: &mut TestAppContext) {
        let surfaces = surfaces(cx, SurfaceBackend::Webview);
        let (id, _events) =
            block_on(surfaces.create_surface(spec(SurfaceKind::Browser, "https://example.com/")))
                .expect("create");
        for result in [
            mount_focus(cx, &surfaces, id),
            block_on(surfaces.surface_command(id, SurfaceCommand::Focus)),
            block_on(surfaces.surface_command(id, SurfaceCommand::Script("1".into()))),
            block_on(surfaces.surface_command(id, SurfaceCommand::Back)),
            block_on(surfaces.surface_command(id, SurfaceCommand::Forward)),
        ] {
            assert!(
                matches!(result, Err(HostError::InvalidInput(_))),
                "{result:?}"
            );
        }
    }

    /// Navigating before the first layout makes the new address the one the
    /// view is created at; only a browser navigates.
    #[gpui::test]
    fn navigation_before_the_first_layout_becomes_the_mounted_address(cx: &mut TestAppContext) {
        let surfaces = surfaces(cx, SurfaceBackend::Webview);
        let (browser, _events) = block_on(surfaces.create_surface(SurfaceSpec {
            init_script: Some("window.ready = true;".into()),
            ..spec(SurfaceKind::Browser, "about:blank")
        }))
        .expect("create");
        assert_eq!(
            block_on(surfaces.surface_command(
                browser,
                SurfaceCommand::Navigate("https://example.com/next".into())
            )),
            Ok(())
        );
        let surface = surfaces.registry.surface(browser).unwrap();
        let request = surface.request.borrow();
        assert_eq!(request.content(), "https://example.com/next");
        assert_eq!(request.script_source(), Some("window.ready = true;"));
        assert_eq!(request.authorization_value(), None);
        drop(request);

        let (pdf, _events) =
            block_on(surfaces.create_surface(spec(SurfaceKind::Pdf, "https://example.com/a.pdf")))
                .expect("create");
        assert!(matches!(
            block_on(surfaces.surface_command(pdf, SurfaceCommand::Navigate("about:blank".into()))),
            Err(HostError::InvalidInput(_))
        ));
    }

    /// An owner frame's suppression sticks until another owner frame lifts it.
    #[gpui::test]
    fn owner_suppression_survives_until_lifted(cx: &mut TestAppContext) {
        let surfaces = surfaces(cx, SurfaceBackend::Webview);
        let (id, _events) =
            block_on(surfaces.create_surface(spec(SurfaceKind::Video, "about:blank")))
                .expect("create");
        surfaces
            .surface_frame(
                id,
                SurfaceFrame {
                    suppressed: true,
                    ..frame()
                },
            )
            .unwrap();
        let surface = surfaces.registry.surface(id).unwrap();
        assert!(surface.suppressed.get());
        assert!(!surface.view.borrow().is_visible());
        surfaces.surface_frame(id, frame()).unwrap();
        assert!(!surface.suppressed.get());
    }

    #[gpui::test]
    fn a_surface_scale_must_be_a_positive_number(cx: &mut TestAppContext) {
        let surfaces = surfaces(cx, SurfaceBackend::Webview);
        for scale in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert!(matches!(
                block_on(surfaces.create_surface(SurfaceSpec {
                    scale,
                    ..spec(SurfaceKind::Pdf, "about:blank")
                })),
                Err(HostError::InvalidInput(_))
            ));
        }
    }
}
