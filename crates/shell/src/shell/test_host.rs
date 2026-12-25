//! A host for tests that open a whole workspace window: no capabilities,
//! storage in memory and the clock the test gives it. The backend reports ready,
//! UI-state reads return an empty document; other backend calls fail. Surfaces
//! are refused unless the test asked for them with [`TestHost::with_surfaces`],
//! project file writes unless it asked with [`TestHost::with_file_writes`], and
//! requests to a path the test holds with [`TestHost::holding_requests`] wait
//! for the test's answer.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use futures::channel::{mpsc, oneshot};
use futures::future::ready;
use futures::StreamExt as _;
use ui_core::host::*;

use crate::stored_document::testing::MemoryStorage;

pub(crate) struct TestHost {
    clock: Rc<dyn Clock>,
    storage: MemoryStorage,
    surfaces: Option<RefCell<TestSurfaces>>,
    file_writes: Option<RefCell<TestFileWrites>>,
    held_requests: Option<HeldRequests>,
    pub(super) external_targets: RefCell<Vec<ExternalTarget>>,
}

/// Requests whose path ends with `suffix`, waiting for the test to answer
/// them, oldest first.
struct HeldRequests {
    suffix: &'static str,
    held: RefCell<VecDeque<(String, oneshot::Sender<Response>)>>,
}

/// Project file writes waiting for the test to land them, oldest first, and
/// how many have landed.
#[derive(Default)]
struct TestFileWrites {
    held: VecDeque<(String, oneshot::Sender<Response>)>,
    landed: usize,
}

/// The surfaces a test host created, by handle, each with the sender that
/// reports its events and the commands it received.
#[derive(Default)]
pub(crate) struct TestSurfaces {
    pub(crate) created: Vec<(
        SurfaceSpec,
        mpsc::UnboundedSender<Result<SurfaceEvent, HostError>>,
    )>,
    pub(crate) commands: Vec<(Handle, SurfaceCommand)>,
}

impl TestHost {
    pub(crate) fn new(clock: Rc<dyn Clock>) -> Self {
        Self {
            clock,
            storage: MemoryStorage::default(),
            surfaces: None,
            file_writes: None,
            held_requests: None,
            external_targets: RefCell::default(),
        }
    }

    /// A host that holds every request whose path ends with `suffix` until
    /// the test answers it with [`Self::answer_held_request`].
    pub(crate) fn holding_requests(clock: Rc<dyn Clock>, suffix: &'static str) -> Self {
        Self {
            held_requests: Some(HeldRequests {
                suffix,
                held: RefCell::default(),
            }),
            ..Self::new(clock)
        }
    }

    /// The paths of the held requests, oldest first.
    pub(crate) fn held_requests(&self) -> Vec<String> {
        let requests = self
            .held_requests
            .as_ref()
            .expect("a host holding requests");
        requests
            .held
            .borrow()
            .iter()
            .map(|(path, _)| path.clone())
            .collect()
    }

    /// Answers the oldest held request with `status` and the JSON `body`. A
    /// request its caller gave up on takes the answer and drops it.
    pub(crate) fn answer_held_request(&self, status: u16, body: serde_json::Value) {
        let requests = self
            .held_requests
            .as_ref()
            .expect("a host holding requests");
        let (_, answer) = requests
            .held
            .borrow_mut()
            .pop_front()
            .expect("a held request");
        let _ = answer.send(Response {
            status,
            content_type: Some("application/json".into()),
            revision: None,
            body: serde_json::to_vec(&body).expect("a JSON body"),
        });
    }

    /// A host that holds every project file write until the test lands it
    /// with [`Self::land_file_write`].
    pub(crate) fn with_file_writes(clock: Rc<dyn Clock>) -> Self {
        Self {
            file_writes: Some(RefCell::default()),
            ..Self::new(clock)
        }
    }

    /// The texts of the file writes waiting to land, oldest first.
    pub(crate) fn held_file_writes(&self) -> Vec<String> {
        let writes = self.file_writes.as_ref().expect("a host with file writes");
        writes
            .borrow()
            .held
            .iter()
            .map(|(content, _)| content.clone())
            .collect()
    }

    /// Lands the oldest held file write; the file is then at `disk-<n>`.
    pub(crate) fn land_file_write(&self) {
        let writes = self.file_writes.as_ref().expect("a host with file writes");
        let mut writes = writes.borrow_mut();
        let (content, answer) = writes.held.pop_front().expect("a held file write");
        writes.landed += 1;
        let body = serde_json::json!({
            "file": {
                "relative_path": "",
                "content": content,
                "size": content.len(),
                "truncated": false,
                "modified_at": null,
                "revision": format!("disk-{}", writes.landed),
            }
        });
        let _ = answer.send(Response {
            status: 200,
            content_type: Some("application/json".into()),
            revision: None,
            body: serde_json::to_vec(&body).expect("a JSON body"),
        });
    }

    /// A host that creates every surface a view asks for and lets the test
    /// report events from it.
    pub(crate) fn with_surfaces(clock: Rc<dyn Clock>) -> Self {
        Self {
            surfaces: Some(RefCell::default()),
            ..Self::new(clock)
        }
    }

    /// Reports `event` from the surface created `index`-th.
    pub(crate) fn report(&self, index: usize, event: SurfaceEvent) {
        let surfaces = self.surfaces.as_ref().expect("a host with surfaces");
        surfaces.borrow().created[index]
            .1
            .unbounded_send(Ok(event))
            .expect("surface stream open");
    }

    /// The specs of the surfaces created so far, in order.
    pub(crate) fn created_surfaces(&self) -> Vec<SurfaceSpec> {
        let surfaces = self.surfaces.as_ref().expect("a host with surfaces");
        surfaces
            .borrow()
            .created
            .iter()
            .map(|(spec, _)| spec.clone())
            .collect()
    }

    /// The commands surfaces received so far, in order.
    pub(crate) fn surface_commands(&self) -> Vec<(Handle, SurfaceCommand)> {
        let surfaces = self.surfaces.as_ref().expect("a host with surfaces");
        surfaces.borrow().commands.clone()
    }
}

fn unreachable<T: 'static>() -> HostFuture<T> {
    Box::pin(ready(Err(HostError::Io("no backend in this test".into()))))
}

fn unsupported<T: 'static>() -> HostFuture<T> {
    Box::pin(ready(Err(HostError::Unsupported)))
}

impl Transport for TestHost {
    fn request(&self, request: Request) -> HostFuture<Response> {
        if request.method == Method::Get && request.path_and_query.starts_with("/rpc/ui-state") {
            return Box::pin(ready(Ok(Response {
                status: 200,
                content_type: Some("application/json".into()),
                revision: None,
                body: br#"{"database":"test-backend","revision":"","ui_state":{}}"#.to_vec(),
            })));
        }
        if let Some(writes) = &self.file_writes {
            if request.method == Method::Put && request.path_and_query.ends_with("/file") {
                let content = serde_json::from_slice::<serde_json::Value>(&request.body)
                    .ok()
                    .and_then(|body| body["content"].as_str().map(str::to_owned))
                    .unwrap_or_default();
                let (answer, answered) = oneshot::channel();
                writes.borrow_mut().held.push_back((content, answer));
                return Box::pin(async move {
                    answered
                        .await
                        .map_err(|_| HostError::Io("the test dropped the write".into()))
                });
            }
        }
        if let Some(requests) = &self.held_requests {
            let path = request.path_and_query.split('?').next().unwrap_or_default();
            if path.ends_with(requests.suffix) {
                let (answer, answered) = oneshot::channel();
                requests
                    .held
                    .borrow_mut()
                    .push_back((path.to_owned(), answer));
                return Box::pin(async move {
                    answered
                        .await
                        .map_err(|_| HostError::Io("the test dropped the request".into()))
                });
            }
        }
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
    fn open_external(&self, target: ExternalTarget) -> HostFuture<()> {
        self.external_targets.borrow_mut().push(target);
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
    fn create_surface(&self, spec: SurfaceSpec) -> HostFuture<(Handle, HostStream<SurfaceEvent>)> {
        let Some(surfaces) = &self.surfaces else {
            return unsupported();
        };
        let (events, stream) = mpsc::unbounded();
        let mut surfaces = surfaces.borrow_mut();
        surfaces.created.push((spec, events));
        let handle = Handle(surfaces.created.len() as u64);
        Box::pin(ready(Ok((handle, stream.boxed_local()))))
    }
    fn surface_frame(&self, id: Handle, _frame: SurfaceFrame) -> Result<(), HostError> {
        match self.surfaces {
            Some(_) => Ok(()),
            None => Err(HostError::StaleHandle(id)),
        }
    }
    fn surface_command(&self, id: Handle, command: SurfaceCommand) -> HostFuture<()> {
        let Some(surfaces) = &self.surfaces else {
            return Box::pin(ready(Err(HostError::StaleHandle(id))));
        };
        surfaces.borrow_mut().commands.push((id, command));
        Box::pin(ready(Ok(())))
    }
    fn destroy_surface(&self, id: Handle) -> HostFuture<()> {
        match self.surfaces {
            Some(_) => Box::pin(ready(Ok(()))),
            None => Box::pin(ready(Err(HostError::StaleHandle(id)))),
        }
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
    let host = Rc::new(TestHost::new(clock.clone()));
    open_window_with(options("primary"), host, clock, ui_state, cx)
}

/// A workspace window whose host creates the surfaces its views show; the
/// test reports their events and reads their commands through the host.
pub(crate) fn open_window_with_surfaces(
    clock: Rc<dyn Clock>,
    cx: &mut gpui::TestAppContext,
) -> (
    gpui::Entity<super::ChroShell>,
    gpui::VisualTestContext,
    Rc<TestHost>,
) {
    let host = Rc::new(TestHost::with_surfaces(clock.clone()));
    let (shell, window_cx) = open_window_with(
        options("primary"),
        host.clone(),
        clock,
        Default::default(),
        cx,
    );
    (shell, window_cx, host)
}

/// A workspace window whose host holds project file writes until the test
/// lands them.
pub(crate) fn open_window_writing_files(
    clock: Rc<dyn Clock>,
    cx: &mut gpui::TestAppContext,
) -> (
    gpui::Entity<super::ChroShell>,
    gpui::VisualTestContext,
    Rc<TestHost>,
) {
    let host = Rc::new(TestHost::with_file_writes(clock.clone()));
    let (shell, window_cx) = open_window_with(
        options("primary"),
        host.clone(),
        clock,
        Default::default(),
        cx,
    );
    (shell, window_cx, host)
}

/// A workspace window whose host holds requests to paths ending with
/// `suffix` until the test answers them.
pub(crate) fn open_window_holding_requests(
    clock: Rc<dyn Clock>,
    suffix: &'static str,
    cx: &mut gpui::TestAppContext,
) -> (
    gpui::Entity<super::ChroShell>,
    gpui::VisualTestContext,
    Rc<TestHost>,
) {
    let host = Rc::new(TestHost::holding_requests(clock.clone(), suffix));
    let (shell, window_cx) = open_window_with(
        options("primary"),
        host.clone(),
        clock,
        Default::default(),
        cx,
    );
    (shell, window_cx, host)
}

/// The edge toolbar's window over the test host, on an edge platform that
/// samples no global input, so pointer input reaches it only as window events.
pub(crate) fn open_edge_window(
    clock: Rc<dyn Clock>,
    cx: &mut gpui::TestAppContext,
) -> (gpui::Entity<super::ChroShell>, gpui::VisualTestContext) {
    open_edge_window_on(Rc::new(TestEdgePlatform::default()), clock, cx)
}

/// The edge toolbar's window over the test host, on `platform`.
pub(crate) fn open_edge_window_on(
    platform: Rc<TestEdgePlatform>,
    clock: Rc<dyn Clock>,
    cx: &mut gpui::TestAppContext,
) -> (gpui::Entity<super::ChroShell>, gpui::VisualTestContext) {
    let mut options = options(crate::edge::WINDOW_ID);
    options.edge_platform = Some(platform);
    let host = Rc::new(TestHost::new(clock.clone()));
    open_window_with(options, host, clock, Default::default(), cx)
}

/// The edge window over a host that creates the surfaces its views show.
pub(crate) fn open_edge_window_with_surfaces(
    clock: Rc<dyn Clock>,
    cx: &mut gpui::TestAppContext,
) -> (
    gpui::Entity<super::ChroShell>,
    gpui::VisualTestContext,
    Rc<TestHost>,
) {
    let mut options = options(crate::edge::WINDOW_ID);
    options.edge_platform = Some(Rc::new(TestEdgePlatform::default()));
    let host = Rc::new(TestHost::with_surfaces(clock.clone()));
    let (shell, window_cx) = open_window_with(options, host.clone(), clock, Default::default(), cx);
    (shell, window_cx, host)
}

fn open_window_with(
    options: super::ShellOptions,
    host: Rc<TestHost>,
    clock: Rc<dyn Clock>,
    ui_state: serde_json::Map<String, serde_json::Value>,
    cx: &mut gpui::TestAppContext,
) -> (gpui::Entity<super::ChroShell>, gpui::VisualTestContext) {
    // A host records its version before shared UI runs.
    crate::product::set_version(env!("CARGO_PKG_VERSION"));
    cx.update(|cx| super::init(clock, ui_core::ThemeMode::Light, cx));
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
            shell
                .sessions
                .update(cx, |sessions, cx| sessions.upsert_project(project, cx));
            // As a press on the project in the sidebar: its Home tab opens.
            shell.open_project(id, cx);
            id
        })
    });
    cx.run_until_parked();
    id
}

/// An edge platform with no window system behind it. It names the edge
/// window and delivers global input only when the test gives it them.
#[derive(Default)]
pub(crate) struct TestEdgePlatform {
    window: std::cell::Cell<Option<gpui::WindowHandle<super::ChroShell>>>,
    input: RefCell<Option<mpsc::UnboundedReceiver<crate::edge::model::Sample>>>,
}

impl TestEdgePlatform {
    /// A platform whose global input is what the test sends.
    pub(crate) fn with_input(input: mpsc::UnboundedReceiver<crate::edge::model::Sample>) -> Self {
        Self {
            input: RefCell::new(Some(input)),
            ..Self::default()
        }
    }

    pub(crate) fn set_window(&self, window: gpui::WindowHandle<super::ChroShell>) {
        self.window.set(Some(window));
    }
}

impl super::EdgePlatform for TestEdgePlatform {
    fn open_focus_bar(
        &self,
        _: gpui::Entity<super::ChroShell>,
        _: &gpui::Window,
        _: &mut gpui::App,
    ) -> anyhow::Result<()> {
        Ok(())
    }
    fn restore_main(&self, _: &gpui::Window) {}
    fn capture_attachment(
        &self,
        _: gpui::WeakEntity<super::ChroShell>,
        _: bool,
        _: &'static str,
        _: &gpui::Window,
        _: &mut gpui::App,
    ) -> anyhow::Result<()> {
        Ok(())
    }
    fn window(&self) -> Option<gpui::WindowHandle<super::ChroShell>> {
        self.window.get()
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
    fn local_cursor(&self, _window: &gpui::Window, global: (f32, f32)) -> Option<(f32, f32)> {
        Some(global)
    }
    fn input(&self) -> Option<futures::stream::BoxStream<'static, crate::edge::model::Sample>> {
        self.input.borrow_mut().take().map(|input| input.boxed())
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
