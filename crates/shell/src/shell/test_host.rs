//! A host for tests that open a whole workspace window: no capabilities,
//! storage in memory and the clock the test gives it. The backend reports ready,
//! and every request to it fails as it does while it is unreachable.

use std::rc::Rc;

use futures::future::ready;
use ui_core::host::*;

use crate::stored_document::testing::MemoryStorage;

pub(crate) struct TestHost {
    clock: Rc<dyn Clock>,
    storage: MemoryStorage,
}

impl TestHost {
    pub(crate) fn new(clock: Rc<dyn Clock>) -> Self {
        Self {
            clock,
            storage: MemoryStorage::default(),
        }
    }
}

fn unreachable<T: 'static>() -> HostFuture<T> {
    Box::pin(ready(Err(HostError::Io("no backend in this test".into()))))
}

fn unsupported<T: 'static>() -> HostFuture<T> {
    Box::pin(ready(Err(HostError::Unsupported)))
}

impl Transport for TestHost {
    fn request(&self, _request: Request) -> HostFuture<Response> {
        unreachable()
    }
    fn subscribe(&self, _path_and_query: String) -> HostFuture<HostStream<FeedFrame>> {
        unreachable()
    }
    fn send(&self, subscription: Handle, _frame: FeedFrame) -> HostFuture<()> {
        Box::pin(ready(Err(HostError::StaleHandle(subscription))))
    }
    fn connect(&self, _path_and_query: String) -> HostFuture<(Handle, HostStream<FeedFrame>)> {
        unreachable()
    }
    fn asset(&self, _path_and_query: String) -> HostFuture<Response> {
        unreachable()
    }
    fn submit_feedback(&self, _payload: serde_json::Value) -> HostFuture<Response> {
        unreachable()
    }
}

impl Storage for TestHost {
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

impl Clock for TestHost {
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

impl Interaction for TestHost {
    fn read_clipboard(&self) -> HostFuture<Clipboard> {
        unsupported()
    }
    fn write_clipboard(&self, _clipboard: Clipboard) -> HostFuture<()> {
        unsupported()
    }
    fn pick(&self, _request: PickRequest) -> HostFuture<Option<Vec<PickedFile>>> {
        unsupported()
    }
    fn file(&self, _operation: FileOperation) -> HostFuture<FileResult> {
        unsupported()
    }
    fn save_download(&self, _blob: Blob) -> HostFuture<()> {
        unsupported()
    }
    fn dialog(&self, _dialog: Dialog) -> HostFuture<Option<usize>> {
        unsupported()
    }
    fn open_external(&self, _target: ExternalTarget) -> HostFuture<()> {
        unsupported()
    }
    fn grant_paths(&self, _paths: Vec<String>) -> HostFuture<Vec<FileEntry>> {
        unsupported()
    }
}

impl Terminals for TestHost {
    fn spawn_pty(&self, _spec: PtySpec) -> HostFuture<(Handle, HostStream<PtyEvent>)> {
        unsupported()
    }
    fn write_pty(&self, id: Handle, _bytes: Vec<u8>) -> HostFuture<()> {
        Box::pin(ready(Err(HostError::StaleHandle(id))))
    }
    fn resize_pty(&self, id: Handle, _columns: u16, _rows: u16) -> HostFuture<()> {
        Box::pin(ready(Err(HostError::StaleHandle(id))))
    }
    fn close_pty(&self, id: Handle) -> HostFuture<()> {
        Box::pin(ready(Err(HostError::StaleHandle(id))))
    }
}

impl Surfaces for TestHost {
    fn create_surface(&self, _spec: SurfaceSpec) -> HostFuture<(Handle, HostStream<SurfaceEvent>)> {
        unsupported()
    }
    fn surface_frame(&self, id: Handle, _frame: SurfaceFrame) -> Result<(), HostError> {
        Err(HostError::StaleHandle(id))
    }
    fn surface_command(&self, id: Handle, _command: SurfaceCommand) -> HostFuture<()> {
        Box::pin(ready(Err(HostError::StaleHandle(id))))
    }
    fn destroy_surface(&self, id: Handle) -> HostFuture<()> {
        Box::pin(ready(Err(HostError::StaleHandle(id))))
    }
}

impl Media for TestHost {
    fn font_resources(&self) -> HostFuture<Vec<Blob>> {
        Box::pin(ready(Ok(Vec::new())))
    }
    fn video_thumbnail(&self, _source: Blob) -> HostFuture<Blob> {
        unsupported()
    }
    fn voice(&self, _command: VoiceCommand) -> HostFuture<()> {
        unsupported()
    }
    fn voice_events(&self) -> HostStream<VoiceEvent> {
        Box::pin(futures::stream::pending())
    }
    fn screens(&self) -> HostFuture<Vec<Screen>> {
        unsupported()
    }
    fn capture_screen(&self, _region: Option<ScreenRegion>) -> HostFuture<Blob> {
        unsupported()
    }
}

impl Runtime for TestHost {
    fn window_status(&self, _status: WindowStatus) -> Result<(), HostError> {
        Ok(())
    }
    fn accessibility_update(&self, _update: accesskit::TreeUpdate) -> Result<(), HostError> {
        Ok(())
    }
    fn capabilities(&self) -> Vec<Capability> {
        Vec::new()
    }
    /// The backend reports ready once; every request to it still fails.
    fn events(&self) -> HostStream<HostEvent> {
        use futures::StreamExt as _;
        Box::pin(
            futures::stream::once(ready(Ok(HostEvent::BackendStatus {
                phase: BACKEND_READY.into(),
                message: None,
            })))
            .chain(futures::stream::pending()),
        )
    }
    fn lifecycle(&self, _action: Lifecycle) -> HostFuture<()> {
        unsupported()
    }
    fn notify(&self, _notification: Notification) -> HostFuture<()> {
        unsupported()
    }
    fn developer_event(&self, _name: &'static str, _props: serde_json::Value) {}
}

/// A mount without a surface backend: no surface is shown or focused.
pub(crate) struct NoSurfaces;

impl browser_view::SurfaceMount for NoSurfaces {
    fn element(&self, _id: Handle) -> gpui::AnyElement {
        gpui::IntoElement::into_any_element(gpui::Empty)
    }
    fn focus(
        &self,
        _id: Handle,
        _window: &mut gpui::Window,
        _cx: &mut gpui::App,
    ) -> Result<(), HostError> {
        Err(HostError::Unsupported)
    }
}

/// The starting state of a test workspace window.
pub(crate) fn options(window_id: &str) -> super::ShellOptions {
    super::ShellOptions {
        stored_workspace_ui: None,
        stored_beta_features: None,
        stored_edge_preferences: None,
        crash_report_location: None,
        terminal_snapshot_directory: None,
        performance: None,
        canonical_path: None,
        e2e: super::E2eHooks::default(),
        edge_platform: None,
        app_settings: settings::AppSettings::default(),
        metrics: crate::metrics::LaunchMetrics::disabled(),
        previous_panic_report: None,
        window_id: window_id.into(),
        initial_workspace_path: None,
        initial_route_path: None,
    }
}

/// A workspace window over the test host on `clock`, its UI state preset to
/// `ui_state` (stored before the backend's arrives, as a parity capture
/// does), with its services started.
pub(crate) fn open_window(
    clock: Rc<dyn Clock>,
    ui_state: serde_json::Map<String, serde_json::Value>,
    cx: &mut gpui::TestAppContext,
) -> (gpui::Entity<super::ChroShell>, gpui::VisualTestContext) {
    open_window_with(options("primary"), clock, ui_state, cx)
}

/// The edge toolbar's window over the test host, on an edge platform that
/// samples no global input, so pointer input reaches it only as window events.
pub(crate) fn open_edge_window(
    clock: Rc<dyn Clock>,
    cx: &mut gpui::TestAppContext,
) -> (gpui::Entity<super::ChroShell>, gpui::VisualTestContext) {
    let mut options = options(crate::edge::WINDOW_ID);
    options.edge_platform = Some(Rc::new(QuietEdgePlatform));
    open_window_with(options, clock, Default::default(), cx)
}

fn open_window_with(
    options: super::ShellOptions,
    clock: Rc<dyn Clock>,
    ui_state: serde_json::Map<String, serde_json::Value>,
    cx: &mut gpui::TestAppContext,
) -> (gpui::Entity<super::ChroShell>, gpui::VisualTestContext) {
    // A host records its version before shared UI runs.
    crate::product::set_version(env!("CARGO_PKG_VERSION"));
    cx.update(|cx| super::init(clock.clone(), ui_core::ThemeMode::Light, cx));
    let host = Rc::new(TestHost::new(clock));
    let window = cx.update(|cx| {
        cx.open_window(gpui::WindowOptions::default(), |window, cx| {
            super::open(host.clone(), Rc::new(NoSurfaces), options, window, cx)
        })
        .expect("a test window opens")
    });
    let shell = window.root(cx).expect("the window shows the shell");
    let mut window_cx = gpui::VisualTestContext::from_window(window.into(), cx);
    window_cx.update(|window, cx| {
        window.activate_window();
        shell.update(cx, |shell, cx| {
            for (key, value) in ui_state {
                shell.api.set_ui_value(key, Some(value));
            }
            shell.start_services(cx);
        });
    });
    window_cx.run_until_parked();
    (shell, window_cx)
}

/// The project every fixture window opens.
pub(crate) const FIXTURE_PROJECT: &str = "00000000-0000-4000-8000-000000000001";

/// Finishes onboarding and opens the fixture project (`/fixture`) on its
/// Home tab, as a returning user does.
pub(crate) fn open_fixture_project(
    shell: &gpui::Entity<super::ChroShell>,
    cx: &mut gpui::VisualTestContext,
) -> backend_protocol::ProjectId {
    let id = cx.update(|_, cx| {
        shell.update(cx, |shell, cx| {
            shell.complete_onboarding(cx);
            let project: backend_protocol::Project = serde_json::from_value(serde_json::json!({
                "id": FIXTURE_PROJECT,
                "slug": "fixture",
                "name": "Fixture",
                "git_repo_path": "/fixture",
                "setup_script": null,
                "dev_script": null,
                "cleanup_script": null,
                "copy_files": null,
                "created_at": "2026-12-01T00:00:00Z",
                "updated_at": "2026-12-01T00:00:00Z",
                "is_general": false,
            }))
            .expect("a project");
            let id = project.id;
            // The services hold the project list the window's feed carries,
            // as the backend's project listing would fill it.
            shell.api.publish_project_record(project.clone());
            shell.session_state.backend_projects.push(project);
            // As a press on the project in the sidebar: its Home tab opens.
            shell.open_project(id, cx);
            id
        })
    });
    cx.run_until_parked();
    id
}

/// An edge platform with no window system behind it.
struct QuietEdgePlatform;

impl super::EdgePlatform for QuietEdgePlatform {
    fn window(&self) -> Option<gpui::WindowHandle<super::ChroShell>> {
        None
    }
    fn show(&self, _window: &gpui::Window, _visible: bool) {}
    fn dock(
        &self,
        _window: &gpui::Window,
        _side: crate::edge::model::Side,
        _capture: bool,
        _panel_open: bool,
    ) -> Option<(f32, f32)> {
        None
    }
    fn set_layer(&self, _window: &gpui::Window, _layer: crate::edge::model::Layer) {}
    fn take_pointer(&self, _window: &gpui::Window, _take: bool) {}
    fn text_entry(&self, _window: &gpui::Window, _typing: bool, _open: bool) {}
    fn drop_side(&self, _window: &gpui::Window) -> crate::edge::model::Side {
        crate::edge::model::Side::Left
    }
    fn local_cursor(&self, _window: &gpui::Window, _global: (f32, f32)) -> Option<(f32, f32)> {
        None
    }
    fn sample(&self) -> Option<crate::edge::model::Sample> {
        None
    }
    fn play_sound(&self, _name: &str) {}
    fn main_in_front(&self) -> bool {
        false
    }
    fn open_capture(
        &self,
        _shell: gpui::WeakEntity<super::ChroShell>,
        _target: crate::edge::model::Target,
        _help: &'static str,
        _window: &gpui::Window,
        _cx: &mut gpui::App,
    ) -> anyhow::Result<()> {
        anyhow::bail!("no region picker in this test")
    }
    fn capture_listening(&self, _cx: &gpui::App) -> bool {
        false
    }
    fn capture_gesture(
        &self,
        _gesture: crate::edge::option_tap::OptionGesture,
        _cx: &mut gpui::App,
    ) {
    }
    #[cfg(feature = "edge-parity")]
    fn parity_config(&self) -> Option<crate::edge::probe::Config> {
        None
    }
    #[cfg(feature = "edge-parity")]
    fn write_parity_geometry(&self, _report: &serde_json::Value) {}
}
