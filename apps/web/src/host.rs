//! The web client's host view: one per GPUI window, which is one per browser
//! tab. It is the eight host traits over the web adapters, and shared UI
//! holds it as `Rc<dyn Host>`.

use std::rc::Rc;

use ui_core::host::{
    Blob, Capability, Clipboard, Clock, Dialog, Environment, ExternalTarget, FeedFrame, FileEntry,
    FileOperation, FileResult, Handle, HostError, HostEvent, HostFuture, HostStream, Interaction,
    Lifecycle, Media, Notification, PickRequest, PickedFile, PtyEvent, PtySpec, Request, Response,
    Runtime, Screen, ScreenRegion, Storage, StorageWrite, StoredValue, SurfaceCommand,
    SurfaceEvent, SurfaceFrame, SurfaceSpec, Surfaces, Terminals, Tick, Transport, VoiceCommand,
    VoiceEvent, WindowStatus,
};

use crate::{
    WebInteraction, WebMedia, WebRuntime, WebStorage, WebSurfaces, WebTerminals, WebTransport,
};

pub struct WebHost {
    pub transport: WebTransport,
    pub storage: Rc<WebStorage>,
    pub clock: Rc<dyn Clock>,
    pub interaction: WebInteraction,
    pub terminals: WebTerminals,
    pub surfaces: WebSurfaces,
    pub media: WebMedia,
    pub runtime: WebRuntime,
}

impl Transport for WebHost {
    fn request(&self, request: Request) -> HostFuture<Response> {
        self.transport.request(request)
    }

    fn subscribe(&self, path_and_query: String) -> HostFuture<HostStream<FeedFrame>> {
        self.transport.subscribe(path_and_query)
    }

    fn send(&self, subscription: Handle, frame: FeedFrame) -> HostFuture<()> {
        self.transport.send(subscription, frame)
    }

    fn connect(&self, path_and_query: String) -> HostFuture<(Handle, HostStream<FeedFrame>)> {
        self.transport.connect(path_and_query)
    }

    fn asset(&self, path_and_query: String) -> HostFuture<Response> {
        self.transport.asset(path_and_query)
    }

    fn submit_feedback(&self, payload: serde_json::Value) -> HostFuture<Response> {
        self.transport.submit_feedback(payload)
    }
}

impl Storage for WebHost {
    fn load(&self, key: String) -> HostFuture<Option<StoredValue>> {
        self.storage.load(key)
    }

    fn compare_and_swap(&self, write: StorageWrite) -> HostFuture<String> {
        self.storage.compare_and_swap(write)
    }

    fn remove(&self, key: String, expected_revision: String) -> HostFuture<()> {
        self.storage.remove(key, expected_revision)
    }

    fn flush(&self) -> HostFuture<()> {
        self.storage.flush()
    }
}

impl Clock for WebHost {
    fn monotonic(&self) -> Tick {
        self.clock.monotonic()
    }

    fn unix_millis(&self) -> i64 {
        self.clock.unix_millis()
    }

    fn sleep_until(&self, deadline: Tick) -> HostFuture<()> {
        self.clock.sleep_until(deadline)
    }

    fn environment(&self) -> Environment {
        self.clock.environment()
    }

    fn timezone_name(&self, iana: String, locale: String) -> HostFuture<Option<String>> {
        self.clock.timezone_name(iana, locale)
    }
}

impl Interaction for WebHost {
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

impl Terminals for WebHost {
    fn spawn_pty(&self, spec: PtySpec) -> HostFuture<(Handle, HostStream<PtyEvent>)> {
        self.terminals.spawn_pty(spec)
    }

    fn write_pty(&self, id: Handle, bytes: Vec<u8>) -> HostFuture<()> {
        self.terminals.write_pty(id, bytes)
    }

    fn resize_pty(&self, id: Handle, columns: u16, rows: u16) -> HostFuture<()> {
        self.terminals.resize_pty(id, columns, rows)
    }

    fn close_pty(&self, id: Handle) -> HostFuture<()> {
        self.terminals.close_pty(id)
    }
}

impl Surfaces for WebHost {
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

impl Media for WebHost {
    fn font_resources(&self) -> HostFuture<Vec<Blob>> {
        self.media.font_resources()
    }

    fn video_thumbnail(&self, source: Blob) -> HostFuture<Blob> {
        self.media.video_thumbnail(source)
    }

    fn voice(&self, command: VoiceCommand) -> HostFuture<()> {
        self.media.voice(command)
    }

    fn voice_events(&self) -> HostStream<VoiceEvent> {
        self.media.voice_events()
    }

    fn screens(&self) -> HostFuture<Vec<Screen>> {
        self.media.screens()
    }

    fn capture_screen(&self, region: Option<ScreenRegion>) -> HostFuture<Blob> {
        self.media.capture_screen(region)
    }
}

impl Runtime for WebHost {
    fn window_status(&self, status: WindowStatus) -> Result<(), HostError> {
        self.runtime.window_status(status)
    }

    fn accessibility_update(&self, update: accesskit::TreeUpdate) -> Result<(), HostError> {
        self.runtime.accessibility_update(update)
    }

    fn capabilities(&self) -> Vec<Capability> {
        self.runtime.capabilities()
    }

    fn events(&self) -> HostStream<HostEvent> {
        self.runtime.events()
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
