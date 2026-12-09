//! Backend feeds over the host transport.
//!
//! Every feed is a spawned producer feeding a channel the drivers drain. The
//! producers own the stream protocols: patch documents rebuilt from each
//! connection's snapshot, the first-message stall watchdog, multi-part
//! snapshots, log-document coalescing, and the reconnect/backoff policy of
//! each stream kind. The transport only opens sockets and reports how they
//! ended: a normal close ends its stream, any other end is reported first.

use std::rc::Rc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use backend_protocol::{
    paths, AppEventStreamEvent, BrowserInboundFrame, BrowserOutboundFrame, BrowserQuery,
    BrowserStreamEvent, GitScope, LogEntry, PatchDocument, ProjectId, RepoEventFrame,
    RepoEventFrameType, RepoEventStreamEvent, RunId, StreamEvent, StreamFrame, TaskId,
};
use futures::{FutureExt as _, StreamExt as _};
use serde_json::Value;
use ui_core::host::{FeedFrame, HostError, HostStream, Tick, Transport};

use super::backend::Backend;
use super::rt;
use super::rt::sync::mpsc;

/// The upstream frontend's first-message timeout for patch streams.
pub(super) const FIRST_MESSAGE_STALL: Duration = Duration::from_millis(15_000);
/// WebSocket-upgrade watchdog: a hung upgrade never reaches the first-message
/// watchdog without it.
pub(super) const CONNECT_TIMEOUT: Duration = Duration::from_millis(15_000);
/// Initial backoff before re-dialing a dropped or stalled patch stream.
pub(super) const PATCH_RECONNECT_DELAY: Duration = Duration::from_millis(500);
/// Ceiling for the patch, event-bus and browser reconnect backoff.
pub(super) const RECONNECT_DELAY_MAX: Duration = Duration::from_secs(8);
/// A stream that never opened is normally stale or permanently unavailable;
/// one that opened once retries indefinitely across backend restarts.
pub(super) const MAX_INITIAL_CONNECT_ATTEMPTS: usize = 5;
/// Log consumers render at frame cadence: full log documents are published at
/// most once per window, while the first snapshot and terminal state go out
/// immediately.
const LOG_DOCUMENT_WINDOW: Duration = Duration::from_millis(16);
/// Event buses (repository, app) start their backoff at one second.
const EVENT_BUS_RECONNECT_DELAY: Duration = Duration::from_secs(1);
const BROWSER_RECONNECT_DELAY: Duration = Duration::from_millis(500);
/// Notification sockets (tree, attached workspace files) back off to 30 s.
const NOTIFICATION_RECONNECT_DELAY_MAX: Duration = Duration::from_secs(30);

/// A bidirectional browser stream: commands go out, events come in.
pub(super) struct BrowserSubscription {
    pub(super) commands: mpsc::UnboundedSender<BrowserInboundFrame>,
    pub(super) events: mpsc::UnboundedReceiver<BrowserStreamEvent>,
}

impl Backend {
    /// Tasks for one project, or every project when `project_id` is `None`.
    pub(super) fn subscribe_tasks(
        &self,
        project_id: Option<ProjectId>,
    ) -> mpsc::UnboundedReceiver<StreamEvent> {
        let path = match project_id {
            Some(id) => format!("{}?project_id={id}", paths::TASK_STREAM),
            None => paths::TASK_STREAM.to_string(),
        };
        self.patch_feed(path, serde_json::json!({ "tasks": {} }))
    }

    pub(super) fn subscribe_task_drafts(
        &self,
        project_id: ProjectId,
    ) -> mpsc::UnboundedReceiver<StreamEvent> {
        self.patch_feed(
            paths::task_drafts_stream(project_id),
            serde_json::json!({ "task_drafts": {} }),
        )
    }

    pub(super) fn subscribe_task_runs(
        &self,
        task_id: TaskId,
    ) -> mpsc::UnboundedReceiver<StreamEvent> {
        self.patch_feed(
            paths::task_runs_stream(task_id),
            serde_json::json!({ "task_runs": {} }),
        )
    }

    pub(super) fn subscribe_task_sessions(
        &self,
        task_id: TaskId,
    ) -> mpsc::UnboundedReceiver<StreamEvent> {
        self.patch_feed(
            paths::task_sessions_stream(task_id),
            serde_json::json!({ "task_sessions": {} }),
        )
    }

    pub(super) fn subscribe_session_queue(
        &self,
        task_id: TaskId,
    ) -> mpsc::UnboundedReceiver<StreamEvent> {
        self.patch_feed(
            paths::session_queue_stream(task_id),
            serde_json::json!({ "session_queue": {} }),
        )
    }

    pub(super) fn subscribe_run_logs(&self, run_id: RunId) -> mpsc::UnboundedReceiver<StreamEvent> {
        self.patch_feed(
            paths::run_logs_stream(run_id),
            serde_json::json!({ "entries": [], "approvals": {} }),
        )
    }

    pub(super) fn subscribe_run_diff(
        &self,
        run_id: RunId,
        stats_only: Option<bool>,
    ) -> mpsc::UnboundedReceiver<StreamEvent> {
        self.subscribe_run_diff_scoped(run_id, stats_only, None)
    }

    pub(super) fn subscribe_run_diff_scoped(
        &self,
        run_id: RunId,
        stats_only: Option<bool>,
        scope: Option<backend_protocol::DiffScope>,
    ) -> mpsc::UnboundedReceiver<StreamEvent> {
        self.patch_feed(
            paths::run_diff_stream_scoped(run_id, stats_only, scope),
            serde_json::json!({ "diffs": {}, "approvals": {} }),
        )
    }

    /// Repository notifications for one checkout or worktree. Healthy
    /// repositories can stay silent indefinitely.
    pub(super) fn subscribe_repo_events(
        &self,
        scope: GitScope,
    ) -> mpsc::UnboundedReceiver<RepoEventStreamEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        rt::spawn(run_event_bus(
            self.transport().clone(),
            scope.repo_events_path(),
            tx,
            RepoEventBus,
        ));
        rx
    }

    /// The server-owned global event bus.
    pub(super) fn subscribe_app_events(&self) -> mpsc::UnboundedReceiver<AppEventStreamEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        rt::spawn(run_event_bus(
            self.transport().clone(),
            paths::APP_EVENTS.to_string(),
            tx,
            AppEventBus,
        ));
        rx
    }

    /// `()` each time the project's file tree changed.
    pub(super) fn subscribe_project_tree(
        &self,
        project_id: ProjectId,
    ) -> mpsc::UnboundedReceiver<()> {
        let (tx, rx) = mpsc::unbounded_channel();
        rt::spawn(run_notifications(
            self.transport().clone(),
            paths::project_tree_events(project_id),
            tx,
            TreeNotifications,
        ));
        rx
    }

    /// Changed paths under an attached root; `None` asks for an authoritative
    /// resync after each (re)connection.
    pub(super) fn subscribe_attached_workspace_files(
        &self,
        root: &str,
    ) -> mpsc::UnboundedReceiver<Option<String>> {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("abs_path", root)
            .finish();
        let (tx, rx) = mpsc::unbounded_channel();
        rt::spawn(run_notifications(
            self.transport().clone(),
            format!("{}?{query}", paths::workspace_file_events()),
            tx,
            WorkspaceFileNotifications,
        ));
        rx
    }

    pub(super) fn subscribe_browser(&self, query: BrowserQuery) -> BrowserSubscription {
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        rt::spawn(run_browser(
            self.transport().clone(),
            browser_stream_path(&query),
            command_rx,
            event_tx,
        ));
        BrowserSubscription {
            commands: command_tx,
            events: event_rx,
        }
    }

    /// Patch documents for `path`, each connection starting from `root`.
    fn patch_feed(&self, path: String, root: Value) -> mpsc::UnboundedReceiver<StreamEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        rt::spawn(run_patch_feed(self.transport().clone(), path, root, tx));
        rx
    }
}

fn browser_stream_path(query: &BrowserQuery) -> String {
    let mut pairs = url::form_urlencoded::Serializer::new(String::new());
    if let Some(initial_url) = &query.url {
        pairs.append_pair("url", initial_url);
    }
    if let Some(headless) = query.headless {
        pairs.append_pair("headless", if headless { "true" } else { "false" });
    }
    if let Some(width) = query.width {
        pairs.append_pair("width", &width.to_string());
    }
    if let Some(height) = query.height {
        pairs.append_pair("height", &height.to_string());
    }
    // The stream URL has always carried a query component, empty or not.
    format!("{}?{}", paths::BROWSER_STREAM, pairs.finish())
}

fn host_error_text(error: HostError) -> String {
    match error {
        HostError::Io(message) => message,
        other => other.to_string(),
    }
}

fn frame_text(frame: FeedFrame) -> String {
    match frame {
        FeedFrame::Text(text) => text,
        FeedFrame::Binary(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
    }
}

// ---------------------------------------------------------------------------
// Patch documents
// ---------------------------------------------------------------------------

/// Next patch reconnect delay: double up to the ceiling. Resets to the base
/// after a connection that delivered a stream.
pub(super) fn next_patch_reconnect_delay(current: Duration) -> Duration {
    (current * 2).min(RECONNECT_DELAY_MAX)
}

async fn run_patch_feed(
    transport: Rc<dyn Transport>,
    path: String,
    root: Value,
    tx: mpsc::UnboundedSender<StreamEvent>,
) {
    let mut delay = PATCH_RECONNECT_DELAY;
    let mut ever_connected = false;
    let mut initial_failures = 0usize;
    loop {
        let mut connected = false;
        let result = futures::select! {
            () = tx.closed().fuse() => break,
            result = run_patch_connection(&*transport, &path, &root, &tx, &mut connected).fuse() => result,
        };
        if connected {
            ever_connected = true;
            initial_failures = 0;
            delay = PATCH_RECONNECT_DELAY;
        }
        match result {
            // The stream ended cleanly: nothing more will ever arrive.
            Ok(true) => break,
            Ok(false) => {
                // A clean close of a working connection is not a failure
                // streak, so the backoff starts over.
                delay = PATCH_RECONNECT_DELAY;
                if tx
                    .send(StreamEvent::Disconnected("stream closed".into()))
                    .is_err()
                {
                    break;
                }
            }
            Err(error) => {
                delay = next_patch_reconnect_delay(delay);
                if tx
                    .send(StreamEvent::Disconnected(format!("{error:#}")))
                    .is_err()
                {
                    break;
                }
            }
        }
        if !connected && !ever_connected {
            initial_failures += 1;
            if initial_failures > MAX_INITIAL_CONNECT_ATTEMPTS {
                let _ = tx.send(StreamEvent::Disconnected("Unable to connect".into()));
                break;
            }
        }
        futures::select! {
            () = tx.closed().fuse() => break,
            () = rt::time::sleep(delay) => {}
        }
    }
}

async fn connect_with_timeout(
    transport: &dyn Transport,
    path: &str,
) -> Result<HostStream<FeedFrame>> {
    match rt::time::timeout(CONNECT_TIMEOUT, transport.subscribe(path.to_owned())).await {
        Ok(Ok(frames)) => Ok(frames),
        Ok(Err(error)) => Err(anyhow!(host_error_text(error))),
        Err(_) => bail!("connect {path} timed out after {CONNECT_TIMEOUT:?}"),
    }
}

/// Drive one connection. `Ok(true)` means the stream finished for good.
async fn run_patch_connection(
    transport: &dyn Transport,
    path: &str,
    root: &Value,
    tx: &mpsc::UnboundedSender<StreamEvent>,
    connected: &mut bool,
) -> Result<bool> {
    let mut frames = connect_with_timeout(transport, path).await?;
    *connected = true;

    let mut outbox = DocumentOutbox {
        document: PatchDocument::with_root(root.clone()),
        unsent: Unsent::Nothing,
        snapshot_sent: false,
    };
    // The stall watchdog disarms on any first frame, while the first
    // document sent is the Snapshot, so a non-patch preamble (session id,
    // prompt) never demotes it.
    let mut seen_first = false;
    let coalesce_documents = root.get("entries").is_some_and(Value::is_array);

    loop {
        // Frames already waiting join the unsent document: a state the
        // server sends as many patches at once goes out as one document.
        let next = match frames.next().now_or_never() {
            Some(next) => next,
            None => {
                if outbox.unsent == Unsent::Burst && !outbox.flush(tx) {
                    return Ok(true);
                }
                if let Unsent::At(deadline) = outbox.unsent {
                    futures::select_biased! {
                        () = rt::time::sleep_until(deadline) => {
                            if !outbox.flush(tx) {
                                return Ok(true);
                            }
                            continue;
                        }
                        next = frames.next().fuse() => next,
                    }
                } else if seen_first {
                    frames.next().await
                } else {
                    // Reconnect rather than hang when the snapshot never lands.
                    match rt::time::timeout(FIRST_MESSAGE_STALL, frames.next()).await {
                        Ok(next) => next,
                        Err(_) => bail!("no first message within {FIRST_MESSAGE_STALL:?}"),
                    }
                }
            }
        };

        let frame = match next {
            // A normal close: the run finished, or the stream could not be
            // served at all. Reconnecting would reopen the same dead end.
            None => {
                outbox.flush(tx);
                let _ = tx.send(StreamEvent::Finished);
                return Ok(true);
            }
            Some(Err(HostError::Disconnected)) => {
                outbox.flush(tx);
                return Ok(false);
            }
            Some(Err(error)) => {
                outbox.flush(tx);
                return Err(anyhow!(host_error_text(error))).context("read websocket frame");
            }
            Some(Ok(frame)) => frame,
        };
        let text = frame_text(frame);
        let Some(frame) = StreamFrame::decode(&text) else {
            tracing::warn!(target: "backend", %text, "undecodable stream frame");
            continue;
        };

        let event = match frame {
            StreamFrame::JsonPatch(patch) => {
                if let Err(error) = outbox.document.apply(&patch) {
                    outbox.flush(tx);
                    return Err(error);
                }
                seen_first = true;
                // A snapshot sent in parts is delivered once, when its last
                // part lands: no subscriber ever sees a partial collection.
                if outbox
                    .document
                    .root()
                    .pointer(backend_protocol::SNAPSHOT_PENDING_PATH)
                    .is_none()
                {
                    outbox.unsent = match outbox.unsent {
                        Unsent::At(deadline) => Unsent::At(deadline),
                        _ if coalesce_documents && outbox.snapshot_sent => {
                            Unsent::At(rt::time::now().saturating_add(LOG_DOCUMENT_WINDOW))
                        }
                        _ => Unsent::Burst,
                    };
                }
                continue;
            }
            StreamFrame::Finished => {
                outbox.flush(tx);
                let _ = tx.send(StreamEvent::Finished);
                return Ok(true);
            }
            // A reported failure is not itself terminal: the close that
            // follows decides that. Surface the reason and keep reading.
            StreamFrame::Error(error) => {
                outbox.flush(tx);
                StreamEvent::Disconnected(error)
            }
            other => {
                outbox.flush(tx);
                seen_first = true;
                StreamEvent::Frame(other)
            }
        };

        if tx.send(event).is_err() {
            return Ok(true);
        }
    }
}

/// When an applied document change goes to the consumer.
#[derive(Clone, Copy, PartialEq)]
enum Unsent {
    /// Every change has been sent.
    Nothing,
    /// As soon as no further frame is already waiting.
    Burst,
    /// At this time: a log document goes out at presentation cadence.
    At(Tick),
}

/// One connection's patched document and what of it is still unsent. The
/// first document sent is the Snapshot; later ones are Updates.
struct DocumentOutbox {
    document: PatchDocument,
    unsent: Unsent,
    snapshot_sent: bool,
}

impl DocumentOutbox {
    /// Sends the unsent document, if any. False once the consumer is gone.
    fn flush(&mut self, tx: &mpsc::UnboundedSender<StreamEvent>) -> bool {
        if self.unsent == Unsent::Nothing {
            return true;
        }
        self.unsent = Unsent::Nothing;
        let document = self.document.clone();
        let event = if std::mem::replace(&mut self.snapshot_sent, true) {
            StreamEvent::Update(document)
        } else {
            StreamEvent::Snapshot(document)
        };
        tx.send(event).is_ok()
    }
}

// ---------------------------------------------------------------------------
// Event buses
// ---------------------------------------------------------------------------

/// One notification-only event bus. Buses have no first-message watchdog and
/// surface each (re)connection so consumers can refresh once.
trait EventBus {
    type Event;
    /// Prefix for read failures, as in `"{label}: {error}"`.
    const READ_LABEL: &'static str;
    fn connected(&self, reconnected: bool) -> Self::Event;
    fn disconnected(&self, reason: String) -> Self::Event;
    fn decode(&self, text: &str) -> Option<Self::Event>;
}

struct RepoEventBus;

impl EventBus for RepoEventBus {
    type Event = RepoEventStreamEvent;
    const READ_LABEL: &'static str = "read repository event websocket frame";

    fn connected(&self, reconnected: bool) -> Self::Event {
        RepoEventStreamEvent::Connected { reconnected }
    }

    fn disconnected(&self, reason: String) -> Self::Event {
        RepoEventStreamEvent::Disconnected(reason)
    }

    fn decode(&self, text: &str) -> Option<Self::Event> {
        let frame: RepoEventFrame = match serde_json::from_str(text) {
            Ok(frame) => frame,
            Err(error) => {
                tracing::warn!(target: "backend", %error, %text, "invalid repository event frame");
                return None;
            }
        };
        (frame.frame_type == RepoEventFrameType::RepoEvent)
            .then_some(RepoEventStreamEvent::Event(frame.payload))
    }
}

struct AppEventBus;

impl EventBus for AppEventBus {
    type Event = AppEventStreamEvent;
    const READ_LABEL: &'static str = "read app event websocket frame";

    fn connected(&self, reconnected: bool) -> Self::Event {
        AppEventStreamEvent::Connected { reconnected }
    }

    fn disconnected(&self, reason: String) -> Self::Event {
        AppEventStreamEvent::Disconnected(reason)
    }

    fn decode(&self, text: &str) -> Option<Self::Event> {
        match serde_json::from_str::<LogEntry>(text) {
            Ok(entry) => Some(AppEventStreamEvent::Entry(entry)),
            Err(error) => {
                tracing::warn!(target: "backend", %error, %text, "invalid app event frame");
                None
            }
        }
    }
}

enum BusEnd {
    Clean,
    Unexpected(String),
    SubscriberGone,
}

/// Event-bus backoff: 1 s doubling to 8 s; every post-connect drop restarts
/// at one second.
pub(super) fn event_bus_reconnect_delay(retry_count: usize) -> Duration {
    let exponent = retry_count.saturating_sub(1).min(3) as u32;
    (EVENT_BUS_RECONNECT_DELAY * 2_u32.pow(exponent)).min(RECONNECT_DELAY_MAX)
}

async fn run_event_bus<B: EventBus>(
    transport: Rc<dyn Transport>,
    path: String,
    tx: mpsc::UnboundedSender<B::Event>,
    bus: B,
) {
    let mut ever_connected = false;
    let mut retry_count = 0usize;
    loop {
        let result = run_event_bus_connection(&*transport, &path, &tx, &bus, ever_connected).await;
        let connected = result.as_ref().is_ok_and(|(_, connected)| *connected);
        if connected {
            ever_connected = true;
            retry_count = 0;
        }
        match result {
            Ok((BusEnd::Clean | BusEnd::SubscriberGone, _)) => break,
            Ok((BusEnd::Unexpected(error), _)) => {
                if tx.send(bus.disconnected(error)).is_err() {
                    break;
                }
            }
            Err(error) => {
                if tx.send(bus.disconnected(format!("{error:#}"))).is_err() {
                    break;
                }
            }
        }
        if !connected && !ever_connected {
            retry_count += 1;
            if retry_count > MAX_INITIAL_CONNECT_ATTEMPTS {
                let _ = tx.send(bus.disconnected("Unable to connect".into()));
                break;
            }
        } else {
            retry_count = 1;
        }
        futures::select! {
            () = tx.closed().fuse() => break,
            () = rt::time::sleep(event_bus_reconnect_delay(retry_count)) => {}
        }
    }
}

async fn run_event_bus_connection<B: EventBus>(
    transport: &dyn Transport,
    path: &str,
    tx: &mpsc::UnboundedSender<B::Event>,
    bus: &B,
    ever_connected: bool,
) -> Result<(BusEnd, bool)> {
    let mut frames = futures::select! {
        () = tx.closed().fuse() => return Ok((BusEnd::SubscriberGone, false)),
        frames = transport.subscribe(path.to_owned()).fuse() => {
            frames.map_err(|error| anyhow!(host_error_text(error)))?
        }
    };
    if tx.send(bus.connected(ever_connected)).is_err() {
        return Ok((BusEnd::SubscriberGone, true));
    }
    loop {
        let next = futures::select! {
            () = tx.closed().fuse() => return Ok((BusEnd::SubscriberGone, true)),
            next = frames.next().fuse() => next,
        };
        let frame = match next {
            None => return Ok((BusEnd::Clean, true)),
            Some(Err(HostError::Disconnected)) => {
                return Ok((BusEnd::Unexpected("stream closed".into()), true));
            }
            Some(Err(error)) => {
                return Ok((
                    BusEnd::Unexpected(format!("{}: {}", B::READ_LABEL, host_error_text(error))),
                    true,
                ));
            }
            Some(Ok(frame)) => frame,
        };
        if let Some(event) = bus.decode(&frame_text(frame)) {
            if tx.send(event).is_err() {
                return Ok((BusEnd::SubscriberGone, true));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Change notifications
// ---------------------------------------------------------------------------

/// A text-only change notification socket that retries silently.
trait Notifications {
    type Event;
    /// Delivered after each successful connection, if the kind resyncs.
    fn on_connect(&self) -> Option<Self::Event>;
    fn decode(&self, text: &str) -> Option<Self::Event>;
    /// Whether a delivered notification resets the backoff.
    const EVENT_RESETS_BACKOFF: bool;
    const CONNECT_RESETS_BACKOFF: bool;
}

struct TreeNotifications;

impl Notifications for TreeNotifications {
    type Event = ();
    const EVENT_RESETS_BACKOFF: bool = true;
    const CONNECT_RESETS_BACKOFF: bool = false;

    fn on_connect(&self) -> Option<()> {
        None
    }

    fn decode(&self, text: &str) -> Option<()> {
        (text == "updated").then_some(())
    }
}

struct WorkspaceFileNotifications;

impl Notifications for WorkspaceFileNotifications {
    type Event = Option<String>;
    const EVENT_RESETS_BACKOFF: bool = false;
    const CONNECT_RESETS_BACKOFF: bool = true;

    fn on_connect(&self) -> Option<Option<String>> {
        Some(None)
    }

    fn decode(&self, text: &str) -> Option<Option<String>> {
        let value = serde_json::from_str::<Value>(text).ok()?;
        let path = value.get("relative_path")?.as_str()?;
        Some(Some(path.to_owned()))
    }
}

/// Notification backoff: double up to thirty seconds.
pub(super) fn next_notification_delay(delay: Duration) -> Duration {
    (delay * 2).min(NOTIFICATION_RECONNECT_DELAY_MAX)
}

async fn run_notifications<N: Notifications>(
    transport: Rc<dyn Transport>,
    path: String,
    tx: mpsc::UnboundedSender<N::Event>,
    kind: N,
) {
    let mut delay = Duration::from_secs(1);
    loop {
        let connection = futures::select! {
            () = tx.closed().fuse() => return,
            connection = rt::time::timeout(CONNECT_TIMEOUT, transport.subscribe(path.clone())).fuse() => connection,
        };
        if let Ok(Ok(mut frames)) = connection {
            if N::CONNECT_RESETS_BACKOFF {
                delay = Duration::from_secs(1);
            }
            if let Some(event) = kind.on_connect() {
                if tx.send(event).is_err() {
                    return;
                }
            }
            loop {
                let next = futures::select! {
                    () = tx.closed().fuse() => return,
                    next = frames.next().fuse() => next,
                };
                match next {
                    Some(Ok(FeedFrame::Text(text))) => {
                        if let Some(event) = kind.decode(&text) {
                            if N::EVENT_RESETS_BACKOFF {
                                delay = Duration::from_secs(1);
                            }
                            if tx.send(event).is_err() {
                                return;
                            }
                        }
                    }
                    Some(Ok(FeedFrame::Binary(_))) => {}
                    None | Some(Err(_)) => break,
                }
            }
        }
        futures::select! {
            () = tx.closed().fuse() => return,
            () = rt::time::sleep(delay) => {}
        }
        delay = next_notification_delay(delay);
    }
}

// ---------------------------------------------------------------------------
// Browser
// ---------------------------------------------------------------------------

enum BrowserEnd {
    SubscriberGone,
    CommandsClosed,
    Disconnected(String),
}

async fn run_browser(
    transport: Rc<dyn Transport>,
    path: String,
    mut commands: mpsc::UnboundedReceiver<BrowserInboundFrame>,
    events: mpsc::UnboundedSender<BrowserStreamEvent>,
) {
    let mut reconnected = false;
    let mut delay = BROWSER_RECONNECT_DELAY;
    loop {
        if events.send(BrowserStreamEvent::Connecting).is_err() {
            return;
        }
        match run_browser_connection(&*transport, &path, &mut commands, &events, reconnected).await
        {
            Ok(BrowserEnd::SubscriberGone | BrowserEnd::CommandsClosed) => return,
            Ok(BrowserEnd::Disconnected(error)) => {
                if events
                    .send(BrowserStreamEvent::Disconnected(error))
                    .is_err()
                {
                    return;
                }
            }
            Err(error) => {
                if events
                    .send(BrowserStreamEvent::Disconnected(format!("{error:#}")))
                    .is_err()
                {
                    return;
                }
            }
        }
        reconnected = true;
        futures::select! {
            () = events.closed().fuse() => return,
            () = rt::time::sleep(delay) => {}
        }
        delay = (delay * 2).min(RECONNECT_DELAY_MAX);
    }
}

async fn run_browser_connection(
    transport: &dyn Transport,
    path: &str,
    commands: &mut mpsc::UnboundedReceiver<BrowserInboundFrame>,
    events: &mpsc::UnboundedSender<BrowserStreamEvent>,
    reconnected: bool,
) -> Result<BrowserEnd> {
    let (handle, mut frames) = transport
        .connect(path.to_owned())
        .await
        .map_err(|error| anyhow!(host_error_text(error)))?;
    if events
        .send(BrowserStreamEvent::Connected { reconnected })
        .is_err()
    {
        return Ok(BrowserEnd::SubscriberGone);
    }
    loop {
        futures::select! {
            () = events.closed().fuse() => return Ok(BrowserEnd::SubscriberGone),
            command = commands.recv().fuse() => {
                let Some(command) = command else {
                    return Ok(BrowserEnd::CommandsClosed);
                };
                let text = serde_json::to_string(&command).context("encode browser command")?;
                transport
                    .send(handle, FeedFrame::Text(text))
                    .await
                    .map_err(|error| anyhow!(host_error_text(error)))
                    .context("send browser command")?;
            }
            next = frames.next().fuse() => {
                let frame = match next {
                    None | Some(Err(HostError::Disconnected)) => {
                        return Ok(BrowserEnd::Disconnected("browser stream closed".into()));
                    }
                    Some(Err(error)) => {
                        return Err(anyhow!(host_error_text(error))).context("read browser stream frame");
                    }
                    Some(Ok(frame)) => frame,
                };
                let text = frame_text(frame);
                let frame = match serde_json::from_str::<BrowserOutboundFrame>(&text) {
                    Ok(frame) => frame,
                    Err(error) => {
                        tracing::warn!(target: "browser", %error, "invalid browser stream frame");
                        continue;
                    }
                };
                let event = match frame {
                    BrowserOutboundFrame::Ready { .. } => continue,
                    BrowserOutboundFrame::Frame { data, metadata } => {
                        BrowserStreamEvent::Frame { data, metadata }
                    }
                    BrowserOutboundFrame::State { state } => BrowserStreamEvent::State(state),
                    BrowserOutboundFrame::Tabs { tabs } => BrowserStreamEvent::Tabs(tabs),
                    BrowserOutboundFrame::Error { message } => BrowserStreamEvent::Error(message),
                };
                if events.send(event).is_err() {
                    return Ok(BrowserEnd::SubscriberGone);
                }
            }
        }
    }
}
