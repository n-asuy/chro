//! Desktop implementations of the portable host contract
//! (`ui_core::host`). Shared UI programs against the contract traits; this
//! tree owns the operating-system, filesystem and process code behind them.
//!
//! Files mirror the path of the module whose platform code they hold
//! (`host/motion.rs` holds what `motion.rs` used to query from the OS), so the
//! portable half can move to the shell crate unchanged. Shared UI never
//! imports this tree; the desktop entry point constructs the adapters and
//! injects them: [`DesktopHost`] is one window's host view.

pub(crate) mod accessibility;
pub(crate) mod agent_status;
pub(crate) mod automations;
pub(crate) mod capture;
pub(crate) mod clock;
pub(crate) mod composer_io;
pub(crate) mod edge;
pub(crate) mod foreground_transport;
pub(crate) mod interaction;
pub(crate) mod media;
pub(crate) mod motion;
pub(crate) mod open_in;
#[cfg(feature = "parity-probe")]
pub(crate) mod parity;
pub(crate) mod perf_reports;
pub(crate) mod privacy_guide;
pub(crate) mod runtime;
pub(crate) mod services;
pub(crate) mod storage;
pub(crate) mod surfaces;
pub(crate) mod task_notifications;
pub(crate) mod terminals;
pub(crate) mod video_thumbnail;

use std::rc::Rc;

use gpui::AsyncApp;
use ui_core::host::{
    Blob, Capability, Clipboard, Clock, Dialog, Environment, ExternalTarget, FeedFrame, FileEntry,
    FileOperation, FileResult, Handle, HostError, HostEvent, HostFuture, HostStream, Interaction,
    Lifecycle, Media, Notification, PickRequest, PickedFile, PtyEvent, PtySpec, Request, Response,
    Runtime, Screen, ScreenRegion, Storage, StorageWrite, StoredValue, SurfaceCommand,
    SurfaceEvent, SurfaceFrame, SurfaceSpec, Surfaces, Terminals, Tick, Transport, VoiceCommand,
    VoiceEvent, WindowStatus,
};

use self::{
    foreground_transport::ForegroundTransport,
    interaction::DesktopInteraction,
    media::DesktopMedia,
    runtime::{DesktopProcess, DesktopRuntime},
    storage::DesktopStorage,
    surfaces::{DesktopSurfaces, SurfaceBackend},
    terminals::DesktopTerminals,
};

/// The process-wide adapters every window's host view shares.
pub(crate) struct DesktopServices {
    pub(crate) process: Rc<DesktopProcess>,
    pub(crate) storage: DesktopStorage,
    /// The process clock, or a parity capture's frozen clock over it.
    pub(crate) clock: Rc<dyn Clock>,
    pub(crate) terminals: Rc<DesktopTerminals>,
    pub(crate) media: Rc<DesktopMedia>,
    pub(crate) transport: Rc<ForegroundTransport>,
}

/// Keeps the process's services where window construction finds them.
struct DesktopServicesGlobal(Rc<DesktopServices>);

impl gpui::Global for DesktopServicesGlobal {}

impl DesktopServices {
    /// Makes `services` the process's; the entry point calls this before it
    /// opens a window.
    pub(crate) fn install(services: Rc<DesktopServices>, cx: &mut gpui::App) {
        terminals::TranscriptWorker::install(cx);
        cx.set_global(DesktopServicesGlobal(services));
    }

    pub(crate) fn global(cx: &gpui::App) -> Rc<DesktopServices> {
        cx.global::<DesktopServicesGlobal>().0.clone()
    }
}

/// One window's host: the process-wide adapters plus the window's own
/// interaction, surfaces and runtime.
pub(crate) struct DesktopHost {
    services: Rc<DesktopServices>,
    interaction: DesktopInteraction,
    surfaces: DesktopSurfaces,
    runtime: DesktopRuntime,
}

impl DesktopHost {
    /// The host view of `window`. Call it inside the window's build
    /// closure, before the window is shown: the accessibility adapter must
    /// attach to the native view first.
    pub(crate) fn new(
        services: Rc<DesktopServices>,
        app: AsyncApp,
        window: &mut gpui::Window,
        window_id: String,
    ) -> Self {
        let handle = window.window_handle();
        let (requests, mut incoming) = futures::channel::mpsc::unbounded();
        let bridge =
            accessibility::AccessibilityBridge::install(window, requests).unwrap_or_else(|error| {
                tracing::error!(%error, "failed to install native accessibility adapter");
                accessibility::AccessibilityBridge::detached()
            });
        let runtime = DesktopRuntime::new(
            services.process.clone(),
            app.clone(),
            handle,
            window_id,
            bridge,
        );
        let events = runtime.events();
        // Assistive technology requests become the view's host events.
        app.foreground_executor()
            .spawn(async move {
                use futures::StreamExt as _;
                while let Some(request) = incoming.next().await {
                    events.publish(HostEvent::AccessibilityAction(request));
                }
            })
            .detach();
        Self {
            interaction: DesktopInteraction::new(app.clone(), Some(handle)),
            surfaces: DesktopSurfaces::new(app, handle, SurfaceBackend::for_platform(), {
                let broker = services.process.broker.clone();
                Rc::new(move || broker.backend_response().base_url)
            }),
            runtime,
            services,
        }
    }

    /// The window's surfaces as the workspace's mount.
    pub(crate) fn surface_mount(&self) -> Rc<dyn browser_view::SurfaceMount> {
        Rc::new(self.surfaces.clone())
    }

    pub(crate) fn runtime(&self) -> &DesktopRuntime {
        &self.runtime
    }
}

impl Transport for DesktopHost {
    fn request(&self, request: Request) -> HostFuture<Response> {
        self.services.transport.request(request)
    }
    fn subscribe(&self, path_and_query: String) -> HostFuture<HostStream<FeedFrame>> {
        self.services.transport.subscribe(path_and_query)
    }
    fn send(&self, subscription: Handle, frame: FeedFrame) -> HostFuture<()> {
        self.services.transport.send(subscription, frame)
    }
    fn connect(&self, path_and_query: String) -> HostFuture<(Handle, HostStream<FeedFrame>)> {
        self.services.transport.connect(path_and_query)
    }
    fn asset(&self, path_and_query: String) -> HostFuture<Response> {
        self.services.transport.asset(path_and_query)
    }
    fn submit_feedback(&self, payload: serde_json::Value) -> HostFuture<Response> {
        self.services.transport.submit_feedback(payload)
    }
}

impl Storage for DesktopHost {
    fn load(&self, key: String) -> HostFuture<Option<StoredValue>> {
        self.services.storage.load(key)
    }
    fn compare_and_swap(&self, write: StorageWrite) -> HostFuture<String> {
        self.services.storage.compare_and_swap(write)
    }
    fn remove(&self, key: String, expected_revision: String) -> HostFuture<()> {
        self.services.storage.remove(key, expected_revision)
    }
    fn flush(&self) -> HostFuture<()> {
        self.services.storage.flush()
    }
}

impl Clock for DesktopHost {
    fn monotonic(&self) -> Tick {
        self.services.clock.monotonic()
    }
    fn unix_millis(&self) -> i64 {
        self.services.clock.unix_millis()
    }
    fn sleep_until(&self, deadline: Tick) -> HostFuture<()> {
        self.services.clock.sleep_until(deadline)
    }
    fn environment(&self) -> Environment {
        self.services.clock.environment()
    }
    fn timezone_name(&self, iana: String, locale: String) -> HostFuture<Option<String>> {
        self.services.clock.timezone_name(iana, locale)
    }
}

impl Interaction for DesktopHost {
    fn read_clipboard(&self) -> HostFuture<Clipboard> {
        self.interaction.read_clipboard()
    }
    fn write_clipboard(&self, clipboard: Clipboard) -> HostFuture<()> {
        self.interaction.write_clipboard(clipboard)
    }
    fn pick(&self, request: PickRequest) -> HostFuture<Option<Vec<PickedFile>>> {
        self.interaction.pick(request)
    }
    fn file(&self, operation: FileOperation) -> HostFuture<FileResult> {
        self.interaction.file(operation)
    }
    fn save_download(&self, blob: Blob) -> HostFuture<()> {
        self.interaction.save_download(blob)
    }
    fn dialog(&self, dialog: Dialog) -> HostFuture<Option<usize>> {
        self.interaction.dialog(dialog)
    }
    fn open_external(&self, target: ExternalTarget) -> HostFuture<()> {
        self.interaction.open_external(target)
    }
    fn grant_paths(&self, paths: Vec<String>) -> HostFuture<Vec<FileEntry>> {
        self.interaction.grant_paths(paths)
    }
}

impl Terminals for DesktopHost {
    fn spawn_pty(&self, spec: PtySpec) -> HostFuture<(Handle, HostStream<PtyEvent>)> {
        self.services.terminals.spawn_pty(spec)
    }
    fn write_pty(&self, id: Handle, bytes: Vec<u8>) -> HostFuture<()> {
        self.services.terminals.write_pty(id, bytes)
    }
    fn resize_pty(&self, id: Handle, columns: u16, rows: u16) -> HostFuture<()> {
        self.services.terminals.resize_pty(id, columns, rows)
    }
    fn close_pty(&self, id: Handle) -> HostFuture<()> {
        self.services.terminals.close_pty(id)
    }
}

impl Surfaces for DesktopHost {
    fn create_surface(&self, spec: SurfaceSpec) -> HostFuture<(Handle, HostStream<SurfaceEvent>)> {
        self.surfaces.create_surface(spec)
    }
    fn surface_frame(&self, id: Handle, frame: SurfaceFrame) -> Result<(), HostError> {
        self.surfaces.surface_frame(id, frame)
    }
    fn surface_command(&self, id: Handle, command: SurfaceCommand) -> HostFuture<()> {
        self.surfaces.surface_command(id, command)
    }
    fn destroy_surface(&self, id: Handle) -> HostFuture<()> {
        self.surfaces.destroy_surface(id)
    }
}

impl Media for DesktopHost {
    #[cfg(target_os = "macos")]
    fn begin_screen_preview(&self) -> Result<ui_core::host::ScreenPreview, HostError> {
        self.services.media.capture().preview()
    }

    fn font_resources(&self) -> HostFuture<Vec<Blob>> {
        self.services.media.font_resources()
    }
    fn video_thumbnail(&self, source: Blob) -> HostFuture<Blob> {
        self.services.media.video_thumbnail(source)
    }
    fn voice(&self, command: VoiceCommand) -> HostFuture<()> {
        self.services.media.voice(command)
    }
    fn voice_events(&self) -> HostStream<VoiceEvent> {
        self.services.media.voice_events()
    }
    fn screens(&self) -> HostFuture<Vec<Screen>> {
        self.services.media.screens()
    }
    fn capture_screen(&self, region: Option<ScreenRegion>) -> HostFuture<Blob> {
        self.services.media.capture_screen(region)
    }
}

impl Runtime for DesktopHost {
    fn window_status(&self, status: WindowStatus) -> Result<(), HostError> {
        self.runtime.window_status(status)
    }
    fn accessibility_update(&self, update: accesskit::TreeUpdate) -> Result<(), HostError> {
        self.runtime.accessibility_update(update)
    }
    /// The process's capabilities and this window's child surfaces.
    fn capabilities(&self) -> Vec<Capability> {
        let mut capabilities = self.runtime.capabilities();
        capabilities.extend(self.surfaces.capabilities());
        capabilities
    }
    fn events(&self) -> HostStream<HostEvent> {
        self.runtime.events_stream()
    }
    fn lifecycle(&self, action: Lifecycle) -> HostFuture<()> {
        self.runtime.lifecycle(action)
    }
    fn notify(&self, notification: Notification) -> HostFuture<()> {
        self.runtime.notify(notification)
    }
    fn developer_event(&self, name: &'static str, props: serde_json::Value) {
        self.runtime.developer_event(name, props)
    }
}
