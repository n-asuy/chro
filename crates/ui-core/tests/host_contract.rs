//! Contract tests for `ui_core::host`, written against a deterministic
//! in-memory reference adapter. Each check is a generic function over the
//! trait it exercises so the same assertions describe what every adapter
//! (desktop, web) must do: dropping a future or stream cancels it and removes
//! its listener, storage writes are compare-and-swap, handles are never
//! reused, permission denial and unsupported capabilities are visible errors
//! rather than empty successes.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll},
};

use futures::{
    channel::{mpsc, oneshot},
    executor::block_on,
    task::noop_waker_ref,
    FutureExt, Stream, StreamExt,
};
use ui_core::host::*;

// ---------------------------------------------------------------------------
// Reference adapter
// ---------------------------------------------------------------------------

/// Removes a listener from its registry when the owning future or stream is
/// dropped, which is how cancellation reaches the adapter.
struct Registration {
    id: Handle,
    unregister: Box<dyn Fn(Handle)>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        (self.unregister)(self.id);
    }
}

struct Guarded<T> {
    inner: T,
    _registration: Registration,
}

impl<T: Future + Unpin> Future for Guarded<T> {
    type Output = T::Output;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T::Output> {
        self.inner.poll_unpin(cx)
    }
}

impl<T: Stream + Unpin> Stream for Guarded<T> {
    type Item = T::Item;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<T::Item>> {
        self.inner.poll_next_unpin(cx)
    }
}

type Pending<T> = Rc<RefCell<BTreeMap<u64, oneshot::Sender<Result<T, HostError>>>>>;
type Feeds<T> = Rc<RefCell<BTreeMap<u64, mpsc::UnboundedSender<Result<T, HostError>>>>>;
type Timers = Rc<RefCell<BTreeMap<u64, (Tick, oneshot::Sender<Result<(), HostError>>)>>>;
type EventSubscriber = Rc<RefCell<Option<mpsc::UnboundedSender<Result<HostEvent, HostError>>>>>;

#[derive(Default)]
struct Permissions {
    clipboard_read: bool,
}

#[derive(Default)]
struct ReferenceHost {
    next_handle: Cell<u64>,
    now: Cell<u64>,
    permissions: RefCell<Permissions>,
    capabilities: Vec<Capability>,
    requests: Pending<Response>,
    timers: Timers,
    feeds: Feeds<FeedFrame>,
    ptys: Feeds<PtyEvent>,
    events: EventSubscriber,
    storage: RefCell<BTreeMap<String, StoredValue>>,
    next_revision: Cell<u64>,
}

impl ReferenceHost {
    fn with_capabilities(capabilities: Vec<Capability>) -> Self {
        Self {
            capabilities,
            ..Self::default()
        }
    }

    fn allocate(&self) -> Handle {
        let next = self.next_handle.get() + 1;
        self.next_handle.set(next);
        Handle(next)
    }

    fn pending<T: 'static>(&self, registry: &Pending<T>) -> HostFuture<T> {
        let id = self.allocate();
        let (sender, receiver) = oneshot::channel();
        registry.borrow_mut().insert(id.0, sender);
        let registry = registry.clone();
        Box::pin(
            Guarded {
                inner: receiver,
                _registration: Registration {
                    id,
                    unregister: Box::new(move |id| {
                        registry.borrow_mut().remove(&id.0);
                    }),
                },
            }
            .map(|result| result.unwrap_or(Err(HostError::Cancelled))),
        )
    }

    fn feed<T: 'static>(&self, registry: &Feeds<T>) -> (Handle, HostStream<T>) {
        let id = self.allocate();
        let (sender, receiver) = mpsc::unbounded();
        registry.borrow_mut().insert(id.0, sender);
        let registry = registry.clone();
        let stream = Guarded {
            inner: receiver,
            _registration: Registration {
                id,
                unregister: Box::new(move |id| {
                    registry.borrow_mut().remove(&id.0);
                }),
            },
        };
        (id, Box::pin(stream))
    }

    fn advance(&self, micros: u64) {
        let now = Tick(self.now.get().saturating_add(micros));
        self.now.set(now.0);
        let due: Vec<u64> = self
            .timers
            .borrow()
            .iter()
            .filter(|(_, (deadline, _))| *deadline <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            if let Some((_, sender)) = self.timers.borrow_mut().remove(&id) {
                let _ = sender.send(Ok(()));
            }
        }
    }

    fn revision(&self) -> String {
        let next = self.next_revision.get() + 1;
        self.next_revision.set(next);
        format!("r{next}")
    }

    fn require(&self, capability: Capability) -> Result<(), HostError> {
        if self.capabilities.contains(&capability) {
            Ok(())
        } else {
            Err(HostError::Unsupported)
        }
    }

    fn live_pty(&self, id: Handle) -> Result<(), HostError> {
        if self.ptys.borrow().contains_key(&id.0) {
            Ok(())
        } else {
            Err(HostError::StaleHandle(id))
        }
    }
}

fn ready<T: 'static>(value: Result<T, HostError>) -> HostFuture<T> {
    Box::pin(futures::future::ready(value))
}

impl Transport for ReferenceHost {
    fn request(&self, request: Request) -> HostFuture<Response> {
        if let Err(error) = validate_path_and_query(&request.path_and_query) {
            return ready(Err(error));
        }
        self.pending(&self.requests)
    }
    fn subscribe(&self, path_and_query: String) -> HostFuture<HostStream<FeedFrame>> {
        if let Err(error) = validate_path_and_query(&path_and_query) {
            return ready(Err(error));
        }
        let (_, stream) = self.feed(&self.feeds);
        ready(Ok(stream))
    }
    fn send(&self, _subscription: Handle, _frame: FeedFrame) -> HostFuture<()> {
        ready(Err(HostError::Unsupported))
    }
    fn connect(&self, path_and_query: String) -> HostFuture<(Handle, HostStream<FeedFrame>)> {
        ready(validate_path_and_query(&path_and_query).and(Err(HostError::Unsupported)))
    }
    fn asset(&self, path_and_query: String) -> HostFuture<Response> {
        ready(validate_path_and_query(&path_and_query).and(Err(HostError::Unsupported)))
    }
    fn submit_feedback(&self, _payload: serde_json::Value) -> HostFuture<Response> {
        ready(Err(HostError::Unsupported))
    }
}

impl Storage for ReferenceHost {
    fn load(&self, key: String) -> HostFuture<Option<StoredValue>> {
        ready(Ok(self.storage.borrow().get(&key).cloned()))
    }
    fn compare_and_swap(&self, write: StorageWrite) -> HostFuture<String> {
        let mut storage = self.storage.borrow_mut();
        let current = storage.get(&write.key).map(|value| value.revision.clone());
        match (&write.expected_revision, current) {
            (None, None) => {}
            (Some(expected), Some(actual)) if *expected == actual => {}
            (_, actual_revision) => return ready(Err(HostError::Conflict { actual_revision })),
        }
        let revision = self.revision();
        storage.insert(
            write.key,
            StoredValue {
                bytes: write.bytes,
                revision: revision.clone(),
            },
        );
        ready(Ok(revision))
    }
    fn remove(&self, key: String, expected_revision: String) -> HostFuture<()> {
        let mut storage = self.storage.borrow_mut();
        match storage.get(&key) {
            Some(value) if value.revision == expected_revision => {
                storage.remove(&key);
                ready(Ok(()))
            }
            current => ready(Err(HostError::Conflict {
                actual_revision: current.map(|value| value.revision.clone()),
            })),
        }
    }
    fn flush(&self) -> HostFuture<()> {
        ready(Ok(()))
    }
}

impl Clock for ReferenceHost {
    fn monotonic(&self) -> Tick {
        Tick(self.now.get())
    }
    fn unix_millis(&self) -> i64 {
        1_700_000_000_000 + (self.now.get() / 1000) as i64
    }
    fn sleep_until(&self, deadline: Tick) -> HostFuture<()> {
        if deadline <= self.monotonic() {
            return ready(Ok(()));
        }
        let id = self.allocate();
        let (sender, receiver) = oneshot::channel();
        self.timers.borrow_mut().insert(id.0, (deadline, sender));
        let timers = self.timers.clone();
        Box::pin(
            Guarded {
                inner: receiver,
                _registration: Registration {
                    id,
                    unregister: Box::new(move |id| {
                        timers.borrow_mut().remove(&id.0);
                    }),
                },
            }
            .map(|result| result.unwrap_or(Err(HostError::Cancelled))),
        )
    }
    fn environment(&self) -> Environment {
        Environment {
            locale: "en-US".into(),
            timezone: "UTC".into(),
            reduced_motion: false,
            platform: Platform::Web,
        }
    }
    fn timezone_name(&self, _iana: String, _locale: String) -> HostFuture<Option<String>> {
        ready(Ok(None))
    }
}

impl Interaction for ReferenceHost {
    fn read_clipboard(&self) -> HostFuture<Clipboard> {
        if let Err(error) = self.require(Capability::ClipboardRead) {
            return ready(Err(error));
        }
        if !self.permissions.borrow().clipboard_read {
            return ready(Err(HostError::Denied));
        }
        ready(Ok(Clipboard {
            text: Some("copied".into()),
            files: Vec::new(),
        }))
    }
    fn write_clipboard(&self, _clipboard: Clipboard) -> HostFuture<()> {
        ready(self.require(Capability::ClipboardWrite))
    }
    fn pick(&self, request: PickRequest) -> HostFuture<Option<Vec<PickedFile>>> {
        let capability = match request.kind {
            PickKind::Files { .. } => Capability::FilePick,
            PickKind::Directory => Capability::DirectoryPick,
        };
        ready(self.require(capability).map(|()| None))
    }
    /// Picking always cancels here, so no token is ever live.
    fn file(&self, operation: FileOperation) -> HostFuture<FileResult> {
        let (FileOperation::Read { token }
        | FileOperation::Metadata { token }
        | FileOperation::Reveal { token }
        | FileOperation::List { token }
        | FileOperation::Release { token }) = operation;
        ready(
            self.require(Capability::FilePick)
                .or_else(|_| self.require(Capability::DirectoryPick))
                .and(Err(HostError::StaleHandle(token))),
        )
    }
    fn save_download(&self, _blob: Blob) -> HostFuture<()> {
        ready(Err(HostError::Unsupported))
    }
    fn dialog(&self, _dialog: Dialog) -> HostFuture<Option<usize>> {
        ready(Ok(None))
    }
    fn open_external(&self, target: ExternalTarget) -> HostFuture<()> {
        ready(match target {
            ExternalTarget::Url(_) => Ok(()),
            ExternalTarget::Workspace { .. }
            | ExternalTarget::WorkspaceDocument { .. }
            | ExternalTarget::File { .. } => self.require(Capability::ExternalApp),
        })
    }
    /// The reference host receives no platform paths.
    fn grant_paths(&self, _paths: Vec<String>) -> HostFuture<Vec<FileEntry>> {
        ready(Err(HostError::Unsupported))
    }
}

impl Terminals for ReferenceHost {
    fn spawn_pty(&self, _spec: PtySpec) -> HostFuture<(Handle, HostStream<PtyEvent>)> {
        if let Err(error) = self.require(Capability::Pty) {
            return ready(Err(error));
        }
        ready(Ok(self.feed(&self.ptys)))
    }
    fn write_pty(&self, id: Handle, bytes: Vec<u8>) -> HostFuture<()> {
        ready(self.live_pty(id).map(|()| {
            if let Some(sender) = self.ptys.borrow().get(&id.0) {
                let _ = sender.unbounded_send(Ok(PtyEvent::Output(bytes)));
            }
        }))
    }
    fn resize_pty(&self, id: Handle, _columns: u16, _rows: u16) -> HostFuture<()> {
        ready(self.live_pty(id))
    }
    fn close_pty(&self, id: Handle) -> HostFuture<()> {
        if let Err(error) = self.live_pty(id) {
            return ready(Err(error));
        }
        if let Some(sender) = self.ptys.borrow_mut().remove(&id.0) {
            let _ = sender.unbounded_send(Ok(PtyEvent::Exit(Some(0))));
        }
        ready(Ok(()))
    }
}

impl Surfaces for ReferenceHost {
    fn create_surface(&self, _spec: SurfaceSpec) -> HostFuture<(Handle, HostStream<SurfaceEvent>)> {
        ready(Err(HostError::Unsupported))
    }
    fn surface_frame(&self, _id: Handle, _frame: SurfaceFrame) -> Result<(), HostError> {
        Err(HostError::Unsupported)
    }
    fn surface_command(&self, _id: Handle, _command: SurfaceCommand) -> HostFuture<()> {
        ready(Err(HostError::Unsupported))
    }
    fn destroy_surface(&self, _id: Handle) -> HostFuture<()> {
        ready(Err(HostError::Unsupported))
    }
}

impl Media for ReferenceHost {
    fn font_resources(&self) -> HostFuture<Vec<Blob>> {
        ready(Ok(Vec::new()))
    }
    fn video_thumbnail(&self, _source: Blob) -> HostFuture<Blob> {
        ready(Err(HostError::Unsupported))
    }
    fn voice(&self, _command: VoiceCommand) -> HostFuture<()> {
        ready(self.require(Capability::Speech))
    }
    fn voice_events(&self) -> HostStream<VoiceEvent> {
        Box::pin(futures::stream::empty())
    }
    fn screens(&self) -> HostFuture<Vec<Screen>> {
        ready(Ok(Vec::new()))
    }
    fn capture_screen(&self, _region: Option<ScreenRegion>) -> HostFuture<Blob> {
        ready(Err(HostError::Unsupported))
    }
}

impl Runtime for ReferenceHost {
    fn window_status(&self, _status: WindowStatus) -> Result<(), HostError> {
        Ok(())
    }
    fn accessibility_update(&self, _update: accesskit::TreeUpdate) -> Result<(), HostError> {
        Ok(())
    }
    fn capabilities(&self) -> Vec<Capability> {
        self.capabilities.clone()
    }
    fn events(&self) -> HostStream<HostEvent> {
        let mut slot = self.events.borrow_mut();
        if slot.as_ref().is_some_and(|sender| !sender.is_closed()) {
            return Box::pin(futures::stream::once(futures::future::ready(Err(
                HostError::InvalidInput("host events already have a subscriber".into()),
            ))));
        }
        let (sender, receiver) = mpsc::unbounded();
        // Each view is told the backend's current status first.
        let _ = sender.unbounded_send(Ok(HostEvent::BackendStatus {
            phase: BACKEND_READY.into(),
            message: None,
        }));
        *slot = Some(sender);
        Box::pin(receiver)
    }
    fn lifecycle(&self, action: Lifecycle) -> HostFuture<()> {
        ready(match action {
            Lifecycle::CheckUpdate | Lifecycle::DownloadUpdate | Lifecycle::InstallUpdate => {
                self.require(Capability::Update)
            }
            Lifecycle::RegisterCli | Lifecycle::UnregisterCli => {
                self.require(Capability::CliInstall)
            }
            Lifecycle::HideToEdge
            | Lifecycle::RestoreFromEdge
            | Lifecycle::SetEdgeWindow { .. } => self.require(Capability::EdgeWindow),
            _ => Ok(()),
        })
    }
    fn notify(&self, _notification: Notification) -> HostFuture<()> {
        ready(self.require(Capability::Notification))
    }
    fn developer_event(&self, _name: &'static str, _props: serde_json::Value) {}
}

// ---------------------------------------------------------------------------
// Polling helpers
// ---------------------------------------------------------------------------

fn poll_once<F: Future + Unpin>(future: &mut F) -> Poll<F::Output> {
    future.poll_unpin(&mut Context::from_waker(noop_waker_ref()))
}

fn poll_stream<S: Stream + Unpin>(stream: &mut S) -> Poll<Option<S::Item>> {
    stream.poll_next_unpin(&mut Context::from_waker(noop_waker_ref()))
}

fn get(path: &str) -> Request {
    Request {
        method: Method::Get,
        path_and_query: path.into(),
        content_type: None,
        body: Vec::new(),
    }
}

fn full_capabilities() -> Vec<Capability> {
    vec![
        Capability::Pty,
        Capability::ClipboardRead,
        Capability::ClipboardWrite,
        Capability::FilePick,
        Capability::Notification,
    ]
}

// ---------------------------------------------------------------------------
// Object safety
// ---------------------------------------------------------------------------

#[test]
fn host_is_usable_as_a_shared_trait_object() {
    let host: Rc<dyn Host> = Rc::new(ReferenceHost::with_capabilities(full_capabilities()));
    assert!(host.capabilities().contains(&Capability::Pty));
    assert_eq!(host.monotonic(), Tick(0));
}

// ---------------------------------------------------------------------------
// Cancellation on drop
// ---------------------------------------------------------------------------

#[test]
fn dropping_a_request_future_removes_its_listener() {
    let host = ReferenceHost::default();
    let mut first = host.request(get("/api/tasks"));
    let second = host.request(get("/api/projects"));
    assert!(poll_once(&mut first).is_pending());
    assert_eq!(host.requests.borrow().len(), 2);

    drop(second);
    assert_eq!(host.requests.borrow().len(), 1);
    drop(first);
    assert!(host.requests.borrow().is_empty());
}

#[test]
fn a_request_whose_adapter_side_is_dropped_resolves_cancelled() {
    let host = ReferenceHost::default();
    let mut pending = host.request(get("/api/tasks"));
    host.requests.borrow_mut().clear();
    assert_eq!(
        poll_once(&mut pending),
        Poll::Ready(Err(HostError::Cancelled))
    );
}

#[test]
fn dropping_a_sleep_cancels_its_timer() {
    let host = ReferenceHost::default();
    let mut kept = host.sleep_until(Tick(2_000));
    let dropped = host.sleep_until(Tick(1_000));
    assert_eq!(host.timers.borrow().len(), 2);

    drop(dropped);
    assert_eq!(host.timers.borrow().len(), 1);
    host.advance(1_500);
    assert!(poll_once(&mut kept).is_pending());
    host.advance(500);
    assert_eq!(poll_once(&mut kept), Poll::Ready(Ok(())));
    assert!(host.timers.borrow().is_empty());
}

#[test]
fn a_deadline_in_the_past_resolves_immediately() {
    let host = ReferenceHost::default();
    host.advance(10);
    assert_eq!(block_on(host.sleep_until(Tick(5))), Ok(()));
    assert!(host.timers.borrow().is_empty());
}

#[test]
fn dropping_a_feed_stream_unsubscribes() {
    let host = ReferenceHost::default();
    let mut feed = block_on(host.subscribe("/api/tasks/stream".into())).unwrap();
    assert_eq!(host.feeds.borrow().len(), 1);
    assert!(poll_stream(&mut feed).is_pending());
    drop(feed);
    assert!(host.feeds.borrow().is_empty());
}

#[test]
fn feed_termination_is_observable() {
    let host = ReferenceHost::default();
    let mut feed = block_on(host.subscribe("/api/tasks/stream".into())).unwrap();
    let sender = host.feeds.borrow().values().next().unwrap().clone();
    sender
        .unbounded_send(Ok(FeedFrame::Text("snapshot".into())))
        .unwrap();
    host.feeds.borrow_mut().clear();
    drop(sender);
    assert_eq!(
        block_on(feed.next()),
        Some(Ok(FeedFrame::Text("snapshot".into())))
    );
    assert_eq!(block_on(feed.next()), None);
}

// ---------------------------------------------------------------------------
// Compare-and-swap storage
// ---------------------------------------------------------------------------

#[cfg(feature = "contract-tests")]
#[test]
fn storage_writes_are_compare_and_swap() {
    futures::executor::block_on(contract_tests::storage_compare_and_swap(
        &ReferenceHost::default(),
        "workspace-ui/v1",
    ));
}

// ---------------------------------------------------------------------------
// Handles
// ---------------------------------------------------------------------------

fn spec() -> PtySpec {
    PtySpec {
        cwd: "/work".into(),
        executable: None,
        args: Vec::new(),
        environment: Vec::new(),
        columns: 80,
        rows: 24,
        login_shell: true,
    }
}

#[test]
fn handles_are_monotonic_and_never_reused() {
    let host = ReferenceHost::with_capabilities(full_capabilities());
    let (first, _first_events) = block_on(host.spawn_pty(spec())).unwrap();
    block_on(host.close_pty(first)).unwrap();
    let (second, _second_events) = block_on(host.spawn_pty(spec())).unwrap();
    assert!(second.0 > first.0);
    assert_ne!(first, second);
}

#[test]
fn a_closed_handle_is_stale_for_every_operation() {
    let host = ReferenceHost::with_capabilities(full_capabilities());
    let (id, mut events) = block_on(host.spawn_pty(spec())).unwrap();
    block_on(host.write_pty(id, b"ls\n".to_vec())).unwrap();
    assert_eq!(
        block_on(events.next()),
        Some(Ok(PtyEvent::Output(b"ls\n".to_vec())))
    );

    block_on(host.close_pty(id)).unwrap();
    assert_eq!(block_on(events.next()), Some(Ok(PtyEvent::Exit(Some(0)))));
    assert_eq!(block_on(events.next()), None, "exit terminates the stream");

    for result in [
        block_on(host.write_pty(id, b"x".to_vec())),
        block_on(host.resize_pty(id, 100, 30)),
        block_on(host.close_pty(id)),
    ] {
        assert_eq!(result, Err(HostError::StaleHandle(id)));
    }
}

// ---------------------------------------------------------------------------
// Permissions and capabilities
// ---------------------------------------------------------------------------

#[test]
fn denied_permission_is_an_error_not_empty_data() {
    let host = ReferenceHost::with_capabilities(full_capabilities());
    assert_eq!(block_on(host.read_clipboard()), Err(HostError::Denied));

    host.permissions.borrow_mut().clipboard_read = true;
    assert_eq!(
        block_on(host.read_clipboard()).map(|clipboard| clipboard.text),
        Ok(Some("copied".into()))
    );
}

#[test]
fn cancelled_pick_and_dialog_are_ok_none() {
    let host = ReferenceHost::with_capabilities(full_capabilities());
    let request = PickRequest {
        title: "Attach".into(),
        kind: PickKind::Files {
            multiple: true,
            mime_types: Vec::new(),
        },
    };
    assert_eq!(block_on(host.pick(request)), Ok(None));
    let dialog = Dialog {
        title: "Discard".into(),
        message: "Discard changes?".into(),
        buttons: vec!["Discard".into(), "Cancel".into()],
    };
    assert_eq!(block_on(host.dialog(dialog)), Ok(None));
}

#[test]
fn unsupported_capability_is_a_visible_outcome() {
    let host = ReferenceHost::with_capabilities(Vec::new());
    assert!(!host.capabilities().contains(&Capability::Pty));
    assert!(matches!(
        block_on(host.spawn_pty(spec())),
        Err(HostError::Unsupported)
    ));
    assert_eq!(block_on(host.read_clipboard()), Err(HostError::Unsupported));
    assert_eq!(
        block_on(host.pick(PickRequest {
            title: "Folder".into(),
            kind: PickKind::Directory,
        })),
        Err(HostError::Unsupported)
    );
    assert_eq!(
        block_on(host.open_external(ExternalTarget::Workspace {
            server_path: "/work".into(),
            application: "editor".into(),
        })),
        Err(HostError::Unsupported)
    );
    assert_eq!(
        block_on(host.lifecycle(Lifecycle::InstallUpdate)),
        Err(HostError::Unsupported)
    );
    assert_eq!(
        block_on(host.voice(VoiceCommand::ProbeStatus)),
        Err(HostError::Unsupported)
    );
}

// ---------------------------------------------------------------------------
// Transport paths and host events
// ---------------------------------------------------------------------------

#[test]
fn transport_rejects_absolute_urls_before_any_listener_exists() {
    let host = ReferenceHost::default();
    for path in ["https://example.com/api", "//example.com/api", "/api#x"] {
        assert!(matches!(
            block_on(host.request(get(path))),
            Err(HostError::InvalidInput(_))
        ));
    }
    assert!(host.requests.borrow().is_empty());
}

#[test]
fn host_events_allow_one_subscriber_per_view() {
    let host = ReferenceHost::default();
    let first = host.events();
    let mut duplicate = host.events();
    assert!(matches!(
        block_on(duplicate.next()),
        Some(Err(HostError::InvalidInput(_)))
    ));
    assert_eq!(block_on(duplicate.next()), None);

    drop(first);
    let mut replacement = host.events();
    assert!(matches!(
        block_on(replacement.next()),
        Some(Ok(HostEvent::BackendStatus { .. }))
    ));
    host.events
        .borrow()
        .as_ref()
        .unwrap()
        .unbounded_send(Ok(HostEvent::Route("/sessions/1".into())))
        .unwrap();
    assert_eq!(
        block_on(replacement.next()),
        Some(Ok(HostEvent::Route("/sessions/1".into())))
    );
}

// ---------------------------------------------------------------------------
// Shared adapter checks
// ---------------------------------------------------------------------------

#[cfg(feature = "contract-tests")]
mod shared_checks {
    use super::*;

    fn capability_sets() -> [Vec<Capability>; 2] {
        [Vec::new(), full_capabilities()]
    }

    #[test]
    fn clock() {
        let host = ReferenceHost::default();
        futures::executor::block_on(contract_tests::clock_reads(&host));
        futures::executor::block_on(contract_tests::clock_sleep_until(&host, |step| {
            host.advance(u64::try_from(step.as_micros()).unwrap())
        }));
    }

    #[test]
    fn transport() {
        futures::executor::block_on(contract_tests::transport_rejects_non_relative_paths(
            &ReferenceHost::default(),
        ));
    }

    #[test]
    fn interaction() {
        for capabilities in capability_sets() {
            let host = ReferenceHost::with_capabilities(capabilities.clone());
            futures::executor::block_on(contract_tests::interaction_rejects_unknown_file_tokens(
                &host,
                &capabilities,
            ));
            futures::executor::block_on(contract_tests::interaction_respects_capabilities(
                &host,
                &capabilities,
            ));
        }
    }

    #[test]
    fn terminals() {
        let host = ReferenceHost::with_capabilities(full_capabilities());
        futures::executor::block_on(contract_tests::terminals_reject_stale_handles(
            &host,
            spec(),
        ));
        for capabilities in capability_sets() {
            let host = ReferenceHost::with_capabilities(capabilities.clone());
            futures::executor::block_on(contract_tests::terminals_respect_capabilities(
                &host,
                &capabilities,
                spec(),
            ));
        }
    }

    #[test]
    fn surfaces_and_media() {
        for capabilities in capability_sets() {
            let host = ReferenceHost::with_capabilities(capabilities.clone());
            futures::executor::block_on(contract_tests::surfaces_respect_capabilities(
                &host,
                &capabilities,
                SurfaceSpec {
                    kind: SurfaceKind::Browser,
                    resource: "/".into(),
                    init_script: None,
                    scale: 1.0,
                    rotation_degrees: 0,
                },
            ));
            futures::executor::block_on(contract_tests::media_respects_capabilities(
                &host,
                &capabilities,
            ));
        }
    }

    #[test]
    fn runtime() {
        for capabilities in capability_sets() {
            let host = ReferenceHost::with_capabilities(capabilities);
            futures::executor::block_on(contract_tests::runtime_respects_capabilities(&host));
            futures::executor::block_on(contract_tests::runtime_events_allow_one_subscriber(&host));
        }
    }
}
