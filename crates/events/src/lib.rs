//! Typed domain events and the snapshot+patch streams built on them.
//!
//! The code that changes domain state publishes what changed, once its write
//! has committed: a task, a run (with its lifecycle transition), a session, a
//! session's queue. Each kind travels on its own topic. Streams open with a
//! snapshot read from the database and then turn the events of their topics
//! into JSON patches; a stream that falls behind a topic resends its
//! snapshot, which supersedes whatever it missed.
//!
//! UI events (open settings, settings changed elsewhere) are kept in their own
//! log so a window that connects late still receives one raised before it.

mod msg_store;
mod session_list;

pub use msg_store::{Delivery, MsgStore};

use std::sync::Arc;

use db::{
    models::{RunPageStart, SessionQueueItem, TaskDraft, TaskRecord, TaskRun, TaskSession},
    types::RunPhase,
    DBService,
};
use futures::{stream::BoxStream, StreamExt};
use json_patch::{AddOperation, Patch, PatchOperation, RemoveOperation, ReplaceOperation};
pub use log_types::LogEntryPusher;
use log_types::{LogEntry, UiEventKind, UiEventPayload};
use serde::Serialize;
use serde_json::Value;
use sqlx::Error as SqlxError;
use thiserror::Error;
use tokio::sync::broadcast;
use tokio_stream::wrappers::BroadcastStream;
use tracing::warn;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum EventError {
    #[error(transparent)]
    Sqlx(#[from] SqlxError),
    #[error(transparent)]
    Serde(#[from] serde_json::Error),
}

/// A task's row changed or the task was deleted.
#[derive(Debug, Clone)]
pub enum TaskEvent {
    /// The task's row as committed.
    Upserted {
        task: Arc<TaskRecord>,
        created: bool,
    },
    /// The task was deleted, and with it its runs, sessions, queue and drafts.
    Removed { task_id: Uuid, project_id: Uuid },
}

impl TaskEvent {
    pub fn task_id(&self) -> Uuid {
        match self {
            Self::Upserted { task, .. } => task.id,
            Self::Removed { task_id, .. } => *task_id,
        }
    }

    pub fn project_id(&self) -> Uuid {
        match self {
            Self::Upserted { task, .. } => task.project_id,
            Self::Removed { project_id, .. } => *project_id,
        }
    }
}

/// A run moved from one lifecycle phase to another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct RunTransition {
    pub from: RunPhase,
    pub to: RunPhase,
}

/// A run's row changed: its lifecycle (`transition`) or its other fields.
#[derive(Debug, Clone)]
pub struct RunEvent {
    pub run: Arc<TaskRun>,
    pub project_id: Uuid,
    pub created: bool,
    pub transition: Option<RunTransition>,
}

/// A session row (one turn's record of the agent session) changed.
#[derive(Debug, Clone)]
pub struct SessionEvent {
    pub session: Arc<TaskSession>,
    pub created: bool,
}

/// A session's queue changed; `items` is the whole queue, in order.
#[derive(Debug, Clone)]
pub struct QueueEvent {
    pub task_id: Uuid,
    pub items: Arc<Vec<SessionQueueItem>>,
}

const TOPIC_CAPACITY: usize = 1024;

struct Topics {
    tasks: broadcast::Sender<TaskEvent>,
    runs: broadcast::Sender<RunEvent>,
    sessions: broadcast::Sender<SessionEvent>,
    queues: broadcast::Sender<QueueEvent>,
    ui: MsgStore,
}

/// Publishes domain events and serves the streams built on them.
#[derive(Clone)]
pub struct EventService {
    db: DBService,
    topics: Arc<Topics>,
}

impl EventService {
    pub fn new(db: DBService) -> Self {
        Self {
            db,
            topics: Arc::new(Topics {
                tasks: broadcast::channel(TOPIC_CAPACITY).0,
                runs: broadcast::channel(TOPIC_CAPACITY).0,
                sessions: broadcast::channel(TOPIC_CAPACITY).0,
                queues: broadcast::channel(TOPIC_CAPACITY).0,
                ui: MsgStore::new(),
            }),
        }
    }

    // --- Publishing -------------------------------------------------------
    //
    // Each call reads the committed row once and hands it to every
    // subscriber. A failed read is logged: publishing never fails the write
    // it reports, and a stream's next snapshot carries the row anyway.

    /// A task was inserted.
    pub async fn task_created(&self, task_id: Uuid) {
        self.publish_task(task_id, true).await;
    }

    /// A task's row changed.
    pub async fn task_changed(&self, task_id: Uuid) {
        self.publish_task(task_id, false).await;
    }

    async fn publish_task(&self, task_id: Uuid, created: bool) {
        match TaskRecord::find_by_id(self.db.pool(), task_id).await {
            Ok(Some(task)) => {
                let _ = self.topics.tasks.send(TaskEvent::Upserted {
                    task: Arc::new(task),
                    created,
                });
            }
            Ok(None) => {}
            Err(error) => warn!(%task_id, %error, "task change not published"),
        }
    }

    /// A task was deleted, with everything it owned.
    pub fn task_removed(&self, task_id: Uuid, project_id: Uuid) {
        let _ = self.topics.tasks.send(TaskEvent::Removed {
            task_id,
            project_id,
        });
    }

    /// A run was inserted.
    pub async fn run_created(&self, run_id: Uuid) {
        self.publish_run(run_id, true, None).await;
    }

    /// A run's row changed outside its lifecycle (branch, commits, ...).
    pub async fn run_changed(&self, run_id: Uuid) {
        self.publish_run(run_id, false, None).await;
    }

    /// A run moved between lifecycle phases.
    pub async fn run_transitioned(&self, run_id: Uuid, transition: RunTransition) {
        self.publish_run(run_id, false, Some(transition)).await;
    }

    async fn publish_run(&self, run_id: Uuid, created: bool, transition: Option<RunTransition>) {
        let read = async {
            let Some(run) = TaskRun::find_by_id(self.db.pool(), run_id).await? else {
                return Ok::<_, SqlxError>(None);
            };
            let project_id: Option<Uuid> =
                sqlx::query_scalar("SELECT project_id FROM task_records WHERE id = ?")
                    .bind(run.task_id)
                    .fetch_optional(self.db.pool())
                    .await?;
            Ok(project_id.map(|project_id| (run, project_id)))
        };
        match read.await {
            Ok(Some((run, project_id))) => {
                let _ = self.topics.runs.send(RunEvent {
                    run: Arc::new(run),
                    project_id,
                    created,
                    transition,
                });
            }
            Ok(None) => {}
            Err(error) => warn!(%run_id, %error, "run change not published"),
        }
    }

    /// A session row was inserted.
    pub async fn session_created(&self, session_id: Uuid) {
        self.publish_session(session_id, true).await;
    }

    /// A session row changed.
    pub async fn session_changed(&self, session_id: Uuid) {
        self.publish_session(session_id, false).await;
    }

    async fn publish_session(&self, session_id: Uuid, created: bool) {
        match TaskSession::find_by_id(self.db.pool(), session_id).await {
            Ok(Some(session)) => {
                let _ = self.topics.sessions.send(SessionEvent {
                    session: Arc::new(session),
                    created,
                });
            }
            Ok(None) => {}
            Err(error) => warn!(%session_id, %error, "session change not published"),
        }
    }

    /// The session's queue changed.
    pub async fn queue_changed(&self, task_id: Uuid) {
        match SessionQueueItem::list_by_task(self.db.pool(), task_id).await {
            Ok(items) => {
                let _ = self.topics.queues.send(QueueEvent {
                    task_id,
                    items: Arc::new(items),
                });
            }
            Err(error) => warn!(%task_id, %error, "queue change not published"),
        }
    }

    pub fn emit_ui_event(&self, kind: UiEventKind, data: Option<Value>) {
        self.topics
            .ui
            .push(LogEntry::UiEvent(UiEventPayload::new(kind, data)));
    }

    // --- Subscribing ------------------------------------------------------

    /// UI events: every one raised so far that is still retained, then live.
    pub fn ui_events(&self) -> BoxStream<'static, LogEntry> {
        self.topics.ui.follow()
    }

    pub fn subscribe_tasks(&self) -> broadcast::Receiver<TaskEvent> {
        self.topics.tasks.subscribe()
    }

    pub fn subscribe_runs(&self) -> broadcast::Receiver<RunEvent> {
        self.topics.runs.subscribe()
    }

    /// Fires whenever something that decides `task_id`'s state may have
    /// changed: the task, one of its runs, or its queue. A lag fires too, as
    /// the missed events may have been this session's.
    pub fn session_activity(&self, task_id: Uuid) -> BoxStream<'static, ()> {
        let tasks = topic(self.topics.tasks.subscribe()).filter(move |live| {
            ready(live.concerns(|event: &TaskEvent| event.task_id() == task_id))
        });
        let runs = topic(self.topics.runs.subscribe()).filter(move |live| {
            ready(live.concerns(|event: &RunEvent| event.run.task_id == task_id))
        });
        let queues = topic(self.topics.queues.subscribe()).filter(move |live| {
            ready(live.concerns(|event: &QueueEvent| event.task_id == task_id))
        });
        futures::stream::select(
            futures::stream::select(tasks.map(|_| ()), runs.map(|_| ())),
            queues.map(|_| ()),
        )
        .boxed()
    }
}

fn ready<T>(value: T) -> futures::future::Ready<T> {
    futures::future::ready(value)
}

/// One item of a topic subscription.
enum Live<T> {
    Event(T),
    /// The subscriber fell behind and events were skipped.
    Lagged,
}

impl<T> Live<T> {
    fn concerns(&self, matches: impl Fn(&T) -> bool) -> bool {
        match self {
            Self::Event(event) => matches(event),
            Self::Lagged => true,
        }
    }
}

fn topic<T: Clone + Send + 'static>(
    receiver: broadcast::Receiver<T>,
) -> BoxStream<'static, Live<T>> {
    BroadcastStream::new(receiver)
        .map(|item| match item {
            Ok(event) => Live::Event(event),
            Err(_) => Live::Lagged,
        })
        .boxed()
}

/// What a resnapshot yields: one entry, or a snapshot sent in parts.
trait SnapshotEntries: Send {
    fn into_entries(self) -> Vec<LogEntry>;
}

impl SnapshotEntries for LogEntry {
    fn into_entries(self) -> Vec<LogEntry> {
        vec![self]
    }
}

impl SnapshotEntries for Vec<LogEntry> {
    fn into_entries(self) -> Vec<LogEntry> {
        self
    }
}

type EntryStream = BoxStream<'static, Result<LogEntry, std::io::Error>>;

/// The snapshot, then the live changes `to_entries` makes of `live`. A lag
/// resends the snapshot, which supersedes whatever was skipped.
fn snapshot_then_live<C, F, S, Fut, E>(
    initial: E,
    live: BoxStream<'static, Live<C>>,
    to_entries: F,
    resnapshot: S,
) -> EntryStream
where
    C: Send + 'static,
    F: Fn(C) -> Vec<LogEntry> + Send + Sync + 'static,
    S: Fn() -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<E, EventError>> + Send + 'static,
    E: SnapshotEntries + 'static,
{
    let to_entries = Arc::new(to_entries);
    let resnapshot = Arc::new(resnapshot);
    let changes = live
        .then(move |item| {
            let to_entries = Arc::clone(&to_entries);
            let resnapshot = Arc::clone(&resnapshot);
            async move {
                match item {
                    Live::Event(change) => to_entries(change).into_iter().map(Ok).collect(),
                    Live::Lagged => {
                        warn!("event stream lagged; resyncing from snapshot");
                        match resnapshot().await {
                            Ok(entries) => entries.into_entries().into_iter().map(Ok).collect(),
                            Err(error) => vec![Err(std::io::Error::other(error))],
                        }
                    }
                }
            }
        })
        .flat_map(futures::stream::iter);
    futures::stream::iter(initial.into_entries().into_iter().map(Ok))
        .chain(changes)
        .boxed()
}

/// A member of a keyed collection, upserted: `add` for a new row, `replace`
/// for a changed one (both set the member whether or not it exists).
fn upsert(collection: &str, id: Uuid, value: Value, created: bool) -> LogEntry {
    let path = format!("/{collection}/{}", escape_segment(&id.to_string()));
    LogEntry::from(Patch(vec![if created {
        PatchOperation::Add(AddOperation { path, value })
    } else {
        PatchOperation::Replace(ReplaceOperation { path, value })
    }]))
}

fn remove(collection: &str, id: Uuid) -> LogEntry {
    LogEntry::from(Patch(vec![PatchOperation::Remove(RemoveOperation {
        path: format!("/{collection}/{}", escape_segment(&id.to_string())),
    })]))
}

fn escape_segment(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

fn to_value(value: &impl Serialize) -> Option<Value> {
    match serde_json::to_value(value) {
        Ok(value) => Some(value),
        Err(error) => {
            warn!(%error, "event value not serializable");
            None
        }
    }
}

#[derive(Debug, Serialize)]
struct TaskRunEventValue<'a> {
    #[serde(flatten)]
    run: &'a TaskRun,
    project_id: Uuid,
}

#[derive(Debug, Serialize)]
struct TaskDraftEventValue {
    #[serde(flatten)]
    draft: TaskDraft,
    project_id: Uuid,
}

/// The longest text a session carries in the sidebar stream. Every text the
/// sidebar shows is a line or two; a longer one is cut, so one session can
/// never outgrow a stream message.
const SIDEBAR_TEXT_BYTES: usize = 4 * 1024;

/// A session as the sidebar stream carries it: without its description,
/// which no sidebar reads and which holds a pasted prompt of any size, and
/// with every text cut to [`SIDEBAR_TEXT_BYTES`].
fn sidebar_value(mut value: Value) -> Value {
    if let Some(task) = value.as_object_mut() {
        task.insert("description".into(), Value::Null);
        for field in task.values_mut() {
            if let Value::String(text) = field {
                if text.len() > SIDEBAR_TEXT_BYTES {
                    let mut end = SIDEBAR_TEXT_BYTES;
                    while !text.is_char_boundary(end) {
                        end -= 1;
                    }
                    text.truncate(end);
                }
            }
        }
    }
    value
}

impl EventService {
    /// Stream tasks for a specific project with initial snapshot + live updates
    pub async fn stream_tasks_raw(&self, project_id: Uuid) -> Result<EntryStream, EventError> {
        let pool = self.db.pool().clone();
        let make_snapshot = move || {
            let pool = pool.clone();
            async move {
                let tasks = TaskRecord::list_by_project(&pool, project_id).await?;
                let mut tasks_map = serde_json::Map::new();
                for task in &tasks {
                    tasks_map.insert(task.id.to_string(), serde_json::to_value(task)?);
                }
                Ok(LogEntry::from(Patch(vec![PatchOperation::Replace(
                    ReplaceOperation {
                        path: "/tasks".to_string(),
                        value: Value::Object(tasks_map),
                    },
                )])))
            }
        };

        // Subscribe before the snapshot read so nothing falls in between.
        let live = topic(self.subscribe_tasks());
        let initial = make_snapshot().await?;
        Ok(snapshot_then_live(
            initial,
            live,
            move |event: TaskEvent| {
                if event.project_id() != project_id {
                    return Vec::new();
                }
                match event {
                    TaskEvent::Upserted { task, created } => to_value(&*task)
                        .map(|value| upsert("tasks", task.id, value, created))
                        .into_iter()
                        .collect(),
                    TaskEvent::Removed { task_id, .. } => vec![remove("tasks", task_id)],
                }
            },
            make_snapshot,
        ))
    }

    /// Stream every unarchived session across all projects: a snapshot, then
    /// live updates.
    ///
    /// Unlike [`EventService::stream_tasks_raw`], no project filter is applied.
    /// Each task value carries its `project_id`, so the cross-project sidebar
    /// can render and route without a per-project subscription. The snapshot
    /// omits archived sessions, so it is the size of the live work rather than
    /// of the whole history; a session archived later arrives as the archived
    /// session with its `archive_reason`, which tells it apart from a deletion
    /// (a removal). No message outgrows a stream message however much live
    /// work there is: each session is bounded by [`sidebar_value`] and the
    /// snapshot is sent in bounded parts ([`log_types::collection_snapshot`]).
    pub async fn stream_all_tasks_raw(&self) -> Result<EntryStream, EventError> {
        let pool = self.db.pool().clone();
        let make_snapshot = move || {
            let pool = pool.clone();
            async move {
                let mut members = Vec::new();
                for task in TaskRecord::list_live(&pool).await? {
                    members.push((
                        task.id.to_string(),
                        sidebar_value(serde_json::to_value(&task)?),
                    ));
                }
                Ok::<_, EventError>(log_types::collection_snapshot(
                    "tasks",
                    members,
                    log_types::SNAPSHOT_PART_BYTES,
                ))
            }
        };

        // Subscribe before the snapshot read so nothing falls in between.
        let live = topic(self.subscribe_tasks());
        let initial = make_snapshot().await?;
        Ok(snapshot_then_live(
            initial,
            live,
            |event: TaskEvent| match event {
                TaskEvent::Upserted { task, .. } => to_value(&*task)
                    .map(|value| upsert("tasks", task.id, sidebar_value(value), false))
                    .into_iter()
                    .collect(),
                TaskEvent::Removed { task_id, .. } => vec![remove("tasks", task_id)],
            },
            make_snapshot,
        ))
    }

    /// Stream a task's runs: a snapshot, then live updates of every run.
    ///
    /// With a `window`, the snapshot holds the newest `window` runs and
    /// [`log_types::RUN_WINDOW_PATH`] says whether older runs exist; a
    /// subscriber pages older runs in through the turns RPC. A task runs one
    /// turn at a time, so its live run is always among the newest. Without a
    /// window the snapshot holds every run. Live updates are per run either
    /// way, so a change never resends the collection. A deleted task empties
    /// the collection.
    pub async fn stream_task_runs_raw(
        &self,
        task_id: Uuid,
        window: Option<usize>,
    ) -> Result<EntryStream, EventError> {
        let pool = self.db.pool().clone();
        let make_snapshot = move || {
            let pool = pool.clone();
            async move {
                let (runs, has_older) = match window {
                    Some(window) => {
                        let page = TaskRun::list_page(&pool, task_id, RunPageStart::Newest, window)
                            .await?;
                        (page.runs, Some(page.has_older))
                    }
                    None => (TaskRun::list_by_task_id(&pool, task_id).await?, None),
                };
                let project_id = TaskRecord::find_by_id(&pool, task_id)
                    .await?
                    .map(|t| t.project_id);
                let mut members = Vec::with_capacity(runs.len());
                if let Some(project_id) = project_id {
                    for run in &runs {
                        let payload = TaskRunEventValue { run, project_id };
                        members.push((run.id.to_string(), serde_json::to_value(&payload)?));
                    }
                }
                Ok::<_, EventError>(match has_older {
                    Some(has_older) => log_types::collection_snapshot_with_meta(
                        "task_runs",
                        members,
                        log_types::SNAPSHOT_PART_BYTES,
                        log_types::RUN_WINDOW_PATH,
                        serde_json::json!({ "has_older": has_older }),
                    ),
                    None => log_types::collection_snapshot(
                        "task_runs",
                        members,
                        log_types::SNAPSHOT_PART_BYTES,
                    ),
                })
            }
        };

        enum Change {
            Run(RunEvent),
            TaskRemoved,
            Other,
        }
        // Subscribe before the snapshot read so nothing falls in between.
        let runs = topic(self.subscribe_runs()).map(|live| match live {
            Live::Event(event) => Live::Event(Change::Run(event)),
            Live::Lagged => Live::Lagged,
        });
        let removals = topic(self.subscribe_tasks()).map(move |live| match live {
            Live::Event(TaskEvent::Removed {
                task_id: removed, ..
            }) if removed == task_id => Live::Event(Change::TaskRemoved),
            Live::Event(_) => Live::Event(Change::Other),
            Live::Lagged => Live::Lagged,
        });
        let live = futures::stream::select(runs, removals).boxed();
        let initial = make_snapshot().await?;
        Ok(snapshot_then_live(
            initial,
            live,
            move |change: Change| match change {
                Change::Run(event) if event.run.task_id == task_id => {
                    let payload = TaskRunEventValue {
                        run: &event.run,
                        project_id: event.project_id,
                    };
                    to_value(&payload)
                        .map(|value| upsert("task_runs", event.run.id, value, event.created))
                        .into_iter()
                        .collect()
                }
                Change::TaskRemoved => vec![LogEntry::from(Patch(vec![PatchOperation::Replace(
                    ReplaceOperation {
                        path: "/task_runs".to_string(),
                        value: Value::Object(Default::default()),
                    },
                )]))],
                Change::Run(_) | Change::Other => Vec::new(),
            },
            make_snapshot,
        ))
    }

    /// Stream a task's sessions: a snapshot, then live updates of every
    /// session. With a `window`, the snapshot holds the sessions of the runs
    /// [`EventService::stream_task_runs_raw`] opens the same window with.
    pub async fn stream_task_sessions_raw(
        &self,
        task_id: Uuid,
        window: Option<usize>,
    ) -> Result<EntryStream, EventError> {
        let pool = self.db.pool().clone();
        let make_snapshot = move || {
            let pool = pool.clone();
            async move {
                let sessions = match window {
                    Some(window) => {
                        let runs = TaskRun::list_page(&pool, task_id, RunPageStart::Newest, window)
                            .await?
                            .runs;
                        let run_ids = runs.iter().map(|run| run.id).collect::<Vec<_>>();
                        TaskSession::list_by_run_ids(&pool, task_id, &run_ids).await?
                    }
                    None => TaskSession::list_by_task_id(&pool, task_id).await?,
                };
                let mut members = Vec::with_capacity(sessions.len());
                for session in sessions {
                    members.push((session.id.to_string(), serde_json::to_value(&session)?));
                }
                Ok::<_, EventError>(log_types::collection_snapshot(
                    "task_sessions",
                    members,
                    log_types::SNAPSHOT_PART_BYTES,
                ))
            }
        };

        // Subscribe before the snapshot read so nothing falls in between.
        let live = topic(self.topics.sessions.subscribe());
        let initial = make_snapshot().await?;
        Ok(snapshot_then_live(
            initial,
            live,
            move |event: SessionEvent| {
                if event.session.task_id != task_id {
                    return Vec::new();
                }
                to_value(&*event.session)
                    .map(|value| upsert("task_sessions", event.session.id, value, event.created))
                    .into_iter()
                    .collect()
            },
            make_snapshot,
        ))
    }

    /// Stream one session's queue with initial snapshot + live updates. Every
    /// change resends the queue, which is short and changes as a whole
    /// (a reorder moves every item).
    pub async fn stream_session_queue_raw(&self, task_id: Uuid) -> Result<EntryStream, EventError> {
        fn queue_patch(items: &[SessionQueueItem]) -> Result<LogEntry, EventError> {
            let mut items_map = serde_json::Map::new();
            for item in items {
                items_map.insert(item.id.to_string(), serde_json::to_value(item)?);
            }
            Ok(LogEntry::from(Patch(vec![PatchOperation::Replace(
                ReplaceOperation {
                    path: "/session_queue".to_string(),
                    value: Value::Object(items_map),
                },
            )])))
        }

        let pool = self.db.pool().clone();
        let make_snapshot = move || {
            let pool = pool.clone();
            async move { queue_patch(&SessionQueueItem::list_by_task(&pool, task_id).await?) }
        };

        // Subscribe before the snapshot read so nothing falls in between.
        let live = topic(self.topics.queues.subscribe());
        let initial = make_snapshot().await?;
        Ok(snapshot_then_live(
            initial,
            live,
            move |event: QueueEvent| {
                if event.task_id != task_id {
                    return Vec::new();
                }
                match queue_patch(&event.items) {
                    Ok(entry) => vec![entry],
                    Err(error) => {
                        warn!(%task_id, %error, "queue change not serializable");
                        Vec::new()
                    }
                }
            },
            make_snapshot,
        ))
    }

    /// Stream task drafts for a specific project. Nothing edits a draft on
    /// the server; a draft goes away with its task, which resends the
    /// snapshot.
    pub async fn stream_task_drafts_raw(
        &self,
        project_id: Uuid,
    ) -> Result<EntryStream, EventError> {
        let pool = self.db.pool().clone();
        let make_snapshot = move || {
            let pool = pool.clone();
            async move {
                let mut drafts_map = serde_json::Map::new();
                for draft in TaskDraft::list_by_project(&pool, project_id).await? {
                    let id = draft.id.to_string();
                    let payload = TaskDraftEventValue { draft, project_id };
                    drafts_map.insert(id, serde_json::to_value(&payload)?);
                }
                Ok(LogEntry::from(Patch(vec![PatchOperation::Replace(
                    ReplaceOperation {
                        path: "/task_drafts".to_string(),
                        value: Value::Object(drafts_map),
                    },
                )])))
            }
        };

        // Subscribe before the snapshot read so nothing falls in between. A
        // removed task of this project resnapshots like a lag does.
        let removals = topic(self.subscribe_tasks())
            .map(move |live| match live {
                Live::Event(TaskEvent::Removed {
                    project_id: removed,
                    ..
                }) if removed == project_id => Live::Lagged,
                Live::Event(_) => Live::Event(()),
                Live::Lagged => Live::Lagged,
            })
            .boxed();
        let initial = make_snapshot().await?;
        Ok(snapshot_then_live(
            initial,
            removals,
            |()| Vec::new(),
            make_snapshot,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upsert_adds_a_new_member_and_replaces_a_changed_one() {
        let id = Uuid::nil();
        let LogEntry::JsonPatch(added) = upsert("tasks", id, Value::Null, true) else {
            panic!("a patch");
        };
        let LogEntry::JsonPatch(replaced) = upsert("tasks", id, Value::Null, false) else {
            panic!("a patch");
        };
        assert_eq!(added[0]["op"], "add");
        assert_eq!(replaced[0]["op"], "replace");
        assert_eq!(added[0]["path"], format!("/tasks/{id}"));
    }

    #[test]
    fn sidebar_values_drop_the_description_and_cut_long_text() {
        let value = sidebar_value(serde_json::json!({
            "description": "x",
            "title": "é".repeat(SIDEBAR_TEXT_BYTES),
        }));
        assert_eq!(value["description"], Value::Null);
        assert!(value["title"].as_str().unwrap().len() <= SIDEBAR_TEXT_BYTES);
    }
}
