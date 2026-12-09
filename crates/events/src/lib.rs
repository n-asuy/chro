mod msg_store;
mod session_list;

pub use msg_store::MsgStore;

use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use db::{
    models::{SessionQueueItem, TaskDraft, TaskRecord, TaskRun, TaskSession},
    DBService,
};
use json_patch::{AddOperation, Patch, PatchOperation, RemoveOperation, ReplaceOperation};
pub use log_types::LogEntryPusher;
use log_types::{LogEntry, UiEventKind, UiEventPayload};
use parking_lot::RwLock;
use serde::Serialize;
use serde_json::Value;
use sqlx::sqlite::SqliteOperation;
use sqlx::{Decode, Error as SqlxError, Pool, Row, Sqlite};
use thiserror::Error;
use tokio::{runtime::Handle, sync::mpsc, sync::RwLock as AsyncRwLock};
use tracing::error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum EventError {
    #[error(transparent)]
    Sqlx(#[from] SqlxError),
    #[error(transparent)]
    Serde(#[from] serde_json::Error),
}

#[derive(Clone)]
pub struct EventResources {
    msg_store: Arc<MsgStore>,
    entry_counter: Arc<AsyncRwLock<usize>>,
    indexes: EventIndexes,
}

impl EventResources {
    pub fn new() -> Self {
        Self {
            msg_store: Arc::new(MsgStore::new()),
            entry_counter: Arc::new(AsyncRwLock::new(0)),
            indexes: EventIndexes::new(),
        }
    }

    pub fn msg_store(&self) -> Arc<MsgStore> {
        self.msg_store.clone()
    }

    pub fn entry_counter(&self) -> Arc<AsyncRwLock<usize>> {
        self.entry_counter.clone()
    }

    pub(crate) fn indexes(&self) -> EventIndexes {
        self.indexes.clone()
    }
}

impl Default for EventResources {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone)]
struct EventIndexes {
    task_projects: Arc<RwLock<HashMap<Uuid, Uuid>>>,
    task_rowids: Arc<RwLock<HashMap<i64, Uuid>>>,
    run_projects: Arc<RwLock<HashMap<Uuid, Uuid>>>,
    run_tasks: Arc<RwLock<HashMap<Uuid, Uuid>>>,
    run_rowids: Arc<RwLock<HashMap<i64, Uuid>>>,
    session_tasks: Arc<RwLock<HashMap<Uuid, Uuid>>>,
    session_rowids: Arc<RwLock<HashMap<i64, Uuid>>>,
    draft_projects: Arc<RwLock<HashMap<Uuid, Uuid>>>,
    draft_rowids: Arc<RwLock<HashMap<i64, Uuid>>>,
    queue_tasks: Arc<RwLock<HashMap<Uuid, Uuid>>>,
}

impl EventIndexes {
    fn new() -> Self {
        Self {
            task_projects: Arc::new(RwLock::new(HashMap::new())),
            task_rowids: Arc::new(RwLock::new(HashMap::new())),
            run_projects: Arc::new(RwLock::new(HashMap::new())),
            run_tasks: Arc::new(RwLock::new(HashMap::new())),
            run_rowids: Arc::new(RwLock::new(HashMap::new())),
            session_tasks: Arc::new(RwLock::new(HashMap::new())),
            session_rowids: Arc::new(RwLock::new(HashMap::new())),
            draft_projects: Arc::new(RwLock::new(HashMap::new())),
            draft_rowids: Arc::new(RwLock::new(HashMap::new())),
            queue_tasks: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    fn record_task(&self, id: Uuid, project: Uuid) {
        self.task_projects.write().insert(id, project);
    }

    fn track_task_rowid(&self, rowid: i64, id: Uuid) {
        self.task_rowids.write().insert(rowid, id);
    }

    fn project_for_task(&self, id: &Uuid) -> Option<Uuid> {
        self.task_projects.read().get(id).copied()
    }

    fn record_run(&self, id: Uuid, task: Uuid, project: Uuid) {
        self.run_projects.write().insert(id, project);
        self.run_tasks.write().insert(id, task);
    }

    fn track_run_rowid(&self, rowid: i64, id: Uuid) {
        self.run_rowids.write().insert(rowid, id);
    }

    fn task_for_run(&self, id: &Uuid) -> Option<Uuid> {
        self.run_tasks.read().get(id).copied()
    }

    fn record_session(&self, id: Uuid, task: Uuid) {
        self.session_tasks.write().insert(id, task);
    }

    fn track_session_rowid(&self, rowid: i64, id: Uuid) {
        self.session_rowids.write().insert(rowid, id);
    }

    fn task_for_session(&self, id: &Uuid) -> Option<Uuid> {
        self.session_tasks.read().get(id).copied()
    }

    fn record_draft(&self, id: Uuid, project: Uuid) {
        self.draft_projects.write().insert(id, project);
    }

    fn track_draft_rowid(&self, rowid: i64, id: Uuid) {
        self.draft_rowids.write().insert(rowid, id);
    }

    fn record_queued(&self, id: Uuid, task: Uuid) {
        self.queue_tasks.write().insert(id, task);
    }

    fn task_for_queued(&self, id: &Uuid) -> Option<Uuid> {
        self.queue_tasks.read().get(id).copied()
    }
}

pub struct EventService {
    db: DBService,
    resources: EventResources,
    snapshot_seeded: AtomicBool,
}

impl Clone for EventService {
    fn clone(&self) -> Self {
        Self {
            db: self.db.clone(),
            resources: self.resources.clone(),
            snapshot_seeded: AtomicBool::new(self.snapshot_seeded.load(Ordering::SeqCst)),
        }
    }
}

impl EventService {
    pub fn new(db: DBService, resources: EventResources) -> Self {
        Self {
            db,
            resources,
            snapshot_seeded: AtomicBool::new(false),
        }
    }

    pub fn msg_store(&self) -> &Arc<MsgStore> {
        &self.resources.msg_store
    }

    pub fn emit_ui_event(&self, kind: UiEventKind, data: Option<Value>) {
        self.resources
            .msg_store
            .push(LogEntry::UiEvent(UiEventPayload::new(kind, data)));
    }

    pub fn entry_counter(&self) -> &Arc<AsyncRwLock<usize>> {
        &self.resources.entry_counter
    }

    /// Seed the row indexes the hooks and stream filters resolve against.
    ///
    /// Streams build their own initial snapshot from the database, so this
    /// publishes nothing: a whole-database patch here was serialized on every
    /// startup and then read by no one.
    pub async fn hydrate(&self) -> Result<(), EventError> {
        if self.snapshot_seeded.swap(true, Ordering::SeqCst) {
            return Ok(());
        }

        let pool = self.db.pool();

        let tasks = TaskRecord::list_all(pool).await?;
        let task_projects: HashMap<_, _> = tasks
            .iter()
            .map(|task| (task.id, task.project_id))
            .collect();
        {
            let mut guard = self.resources.indexes.task_projects.write();
            guard.clear();
            guard.extend(
                task_projects
                    .iter()
                    .map(|(task, project)| (*task, *project)),
            );
        }
        {
            let mappings = fetch_row_mappings(pool, "task_records").await?;
            let mut rowids = self.resources.indexes.task_rowids.write();
            rowids.clear();
            rowids.extend(mappings);
        }

        let runs = TaskRun::list_all(pool).await?;
        let mut run_ids = HashSet::new();
        {
            let mut projects_guard = self.resources.indexes.run_projects.write();
            let mut tasks_guard = self.resources.indexes.run_tasks.write();
            projects_guard.clear();
            tasks_guard.clear();
            for run in &runs {
                let Some(project_id) = task_projects.get(&run.task_id).copied() else {
                    continue;
                };
                projects_guard.insert(run.id, project_id);
                tasks_guard.insert(run.id, run.task_id);
                run_ids.insert(run.id);
            }
        }
        {
            let mappings = fetch_row_mappings(pool, "task_runs").await?;
            let mut rowids = self.resources.indexes.run_rowids.write();
            rowids.clear();
            rowids.extend(mappings.into_iter().filter(|(_, id)| run_ids.contains(id)));
        }

        let sessions = TaskSession::list_all(pool).await?;
        let mut session_ids = HashSet::new();
        {
            let mut tasks_guard = self.resources.indexes.session_tasks.write();
            tasks_guard.clear();
            for session in &sessions {
                tasks_guard.insert(session.id, session.task_id);
                session_ids.insert(session.id);
            }
        }
        {
            let mappings = fetch_row_mappings(pool, "task_sessions").await?;
            let mut rowids = self.resources.indexes.session_rowids.write();
            rowids.clear();
            rowids.extend(
                mappings
                    .into_iter()
                    .filter(|(_, id)| session_ids.contains(id)),
            );
        }

        let drafts = TaskDraft::list_all(pool).await?;
        let mut draft_ids = HashSet::new();
        {
            let mut guard = self.resources.indexes.draft_projects.write();
            guard.clear();
            for draft in &drafts {
                let Some(project_id) = task_projects.get(&draft.task_id).copied() else {
                    continue;
                };
                guard.insert(draft.id, project_id);
                draft_ids.insert(draft.id);
            }
        }
        {
            let mappings = fetch_row_mappings(pool, "task_drafts").await?;
            let mut rowids = self.resources.indexes.draft_rowids.write();
            rowids.clear();
            rowids.extend(
                mappings
                    .into_iter()
                    .filter(|(_, id)| draft_ids.contains(id)),
            );
        }

        let queued = SessionQueueItem::list_all(pool).await?;
        {
            let mut guard = self.resources.indexes.queue_tasks.write();
            guard.clear();
            guard.extend(queued.iter().map(|item| (item.id, item.task_id)));
        }

        Ok(())
    }

    /// Build a SQLite hook closure that pushes DB changes into the shared [`MsgStore`].
    ///
    /// The hooks only *record* which rows a statement touched; nothing is
    /// published from inside them:
    /// - **preupdate hook** (synchronous): a DELETE's id can only be read before
    ///   the row is gone, so it is captured here and buffered.
    /// - **update hook** (synchronous): buffers the rowid of every INSERT/UPDATE.
    /// - **commit hook**: hands the buffer to the dispatcher.
    /// - **rollback hook**: drops the buffer, so an abandoned write publishes
    ///   nothing.
    ///
    /// Publishing is deferred because the update hook fires *inside* the writing
    /// statement, before its transaction commits, while the row is read back on a
    /// different pool connection. Under WAL that reader sees the last committed
    /// snapshot, so publishing from the hook races the writer's own commit and
    /// can broadcast the pre-update row — and since no further change fires for
    /// that row, the stale value stays the last word (a finished run left
    /// `running`, pinning the composer's Stop button until a reload).
    ///
    /// The dispatcher is a single consumer, so reads also happen in commit order:
    /// concurrent per-row tasks could otherwise let an older read land after a
    /// newer one and reintroduce the same staleness.
    pub fn create_hook(
        resources: &EventResources,
        db_service: DBService,
    ) -> impl for<'a> Fn(
        &'a mut sqlx::sqlite::SqliteConnection,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<(), sqlx::Error>> + Send + 'a>,
    > + Send
           + Sync
           + 'static {
        let msg_store = resources.msg_store();
        let entry_counter = resources.entry_counter();
        let indexes = resources.indexes();

        let (dispatch_tx, dispatch_rx) = mpsc::unbounded_channel::<Vec<PendingChange>>();
        let dispatch_rx = Arc::new(std::sync::Mutex::new(Some(dispatch_rx)));

        move |conn: &mut sqlx::sqlite::SqliteConnection| {
            let msg_store = msg_store.clone();
            let entry_counter = entry_counter.clone();
            let indexes = indexes.clone();
            let db_for_hook = db_service.clone();
            let dispatch_tx = dispatch_tx.clone();
            let dispatch_rx = dispatch_rx.clone();
            Box::pin(async move {
                let mut handle = conn.lock_handle().await?;

                // One dispatcher serves every pooled connection; the first one to
                // connect starts it.
                let receiver = dispatch_rx.lock().ok().and_then(|mut slot| slot.take());
                if let Some(receiver) = receiver {
                    Handle::current().spawn(dispatch_committed_changes(
                        db_for_hook,
                        msg_store,
                        indexes,
                        entry_counter,
                        receiver,
                    ));
                }

                // Buffer of rows this connection has touched since its last
                // commit or rollback.
                let pending: Arc<parking_lot::Mutex<Vec<PendingChange>>> =
                    Arc::new(parking_lot::Mutex::new(Vec::new()));

                let pending_for_preupdate = pending.clone();
                handle.set_preupdate_hook(
                    move |preupdate: sqlx::sqlite::PreupdateHookResult<'_>| {
                        if preupdate.operation != SqliteOperation::Delete {
                            return;
                        }

                        let Some((table, collection)) = streamed_table(preupdate.table) else {
                            return;
                        };

                        // The id (column 0) is only readable while the row still
                        // exists, so it is decoded now and published on commit.
                        let id = preupdate
                            .get_old_column_value(0)
                            .ok()
                            .and_then(|v| <Uuid as Decode<Sqlite>>::decode(v).ok());

                        let Some(id) = id else { return };

                        pending_for_preupdate.lock().push(PendingChange::Delete {
                            table,
                            collection,
                            id,
                        });
                    },
                );

                let pending_for_update = pending.clone();
                handle.set_update_hook(move |hook| {
                    // DELETE is captured by the preupdate hook above, which is the
                    // only place the row is still readable.
                    if matches!(hook.operation, SqliteOperation::Delete) {
                        return;
                    }

                    pending_for_update.lock().push(PendingChange::Upsert {
                        table: hook.table.to_string(),
                        operation: hook.operation.clone(),
                        rowid: hook.rowid,
                    });
                });

                let pending_for_commit = pending.clone();
                handle.set_commit_hook(move || {
                    let changes = std::mem::take(&mut *pending_for_commit.lock());
                    if !changes.is_empty() {
                        let _ = dispatch_tx.send(changes);
                    }
                    // Never veto the commit.
                    true
                });

                let pending_for_rollback = pending;
                handle.set_rollback_hook(move || {
                    pending_for_rollback.lock().clear();
                });

                Ok(())
            })
        }
    }
}

/// A row a statement touched, waiting for its transaction to be decided.
enum PendingChange {
    Upsert {
        table: String,
        operation: SqliteOperation,
        rowid: i64,
    },
    Delete {
        table: &'static str,
        collection: &'static str,
        id: Uuid,
    },
}

/// Tables whose rows are part of the streamed state, and the patch collection
/// each is published under.
const STREAMED_TABLES: [(&str, &str); 5] = [
    ("task_records", "tasks"),
    ("task_runs", "task_runs"),
    ("task_sessions", "task_sessions"),
    ("task_drafts", "task_drafts"),
    ("session_queue", "session_queue"),
];

fn streamed_table(table: &str) -> Option<(&'static str, &'static str)> {
    STREAMED_TABLES.into_iter().find(|(name, _)| *name == table)
}

/// Read back and publish committed rows, one batch at a time in commit order.
///
/// Single-consumer on purpose: a task per row would let an older read land after
/// a newer one and leave the stale value as the last word for that row.
async fn dispatch_committed_changes(
    db: DBService,
    msg_store: Arc<MsgStore>,
    indexes: EventIndexes,
    entry_counter: Arc<AsyncRwLock<usize>>,
    mut receiver: mpsc::UnboundedReceiver<Vec<PendingChange>>,
) {
    while let Some(batch) = receiver.recv().await {
        // SQLite invokes its commit hook before releasing the writer lock.
        // Acquire that lock on the reader connection before reading the batch:
        // this is a commit boundary even for a row first seen after hydration.
        let barrier = match db.pool().begin_with("BEGIN IMMEDIATE").await {
            Ok(transaction) => transaction,
            Err(error) => {
                error!(%error, "event commit barrier failed");
                continue;
            }
        };
        if let Err(error) = barrier.rollback().await {
            error!(%error, "event commit barrier release failed");
            continue;
        }
        for change in batch {
            match change {
                PendingChange::Delete {
                    table,
                    collection,
                    id,
                } => {
                    wait_until_deleted(&db, table, id).await;
                    msg_store.broadcast(LogEntry::from(remove_patch(collection, id)));
                }
                PendingChange::Upsert {
                    table,
                    operation,
                    rowid,
                } => {
                    if streamed_table(&table).is_none() {
                        let mut guard = entry_counter.write().await;
                        *guard += 1;
                        let path = format!("/entries/{}", *guard);
                        msg_store.broadcast(LogEntry::from(Patch(vec![PatchOperation::Add(
                            AddOperation {
                                path,
                                value: serde_json::json!({
                                    "table": table,
                                    "operation": format_sqlite_op(operation),
                                    "rowid": rowid,
                                }),
                            },
                        )])));
                        continue;
                    }

                    publish_changed_row(&db, &msg_store, &indexes, &table, operation, rowid).await;
                }
            }
        }
    }
}

/// Read and publish a row after its writer crossed the commit barrier.
async fn publish_changed_row(
    db: &DBService,
    msg_store: &Arc<MsgStore>,
    indexes: &EventIndexes,
    table: &str,
    operation: SqliteOperation,
    rowid: i64,
) {
    match read_changed_row(db, indexes, table, rowid).await {
        Ok(Some(snapshot)) => {
            let path = format!(
                "/{}/{}",
                snapshot.collection,
                escape_segment(&snapshot.id.to_string())
            );
            let value = snapshot.value;
            msg_store.broadcast(LogEntry::from(Patch(vec![match operation {
                SqliteOperation::Insert => PatchOperation::Add(AddOperation { path, value }),
                _ => PatchOperation::Replace(ReplaceOperation { path, value }),
            }])));
        }
        // A later committed delete can remove a row before this batch is read.
        // Its own queued remove patch remains authoritative.
        Ok(None) => {}
        Err(error) => error!(%error, "event row read failed"),
    }
}

/// A committed row, ready to publish.
struct RowSnapshot {
    collection: &'static str,
    id: Uuid,
    value: Value,
}

/// Read back the row a change refers to, refreshing the routing indexes.
///
/// `Ok(None)` means the row is not visible on this connection: either it was
/// deleted again, or — the case this whole path guards against — the writer's
/// transaction has not landed yet.
async fn read_changed_row(
    db: &DBService,
    indexes: &EventIndexes,
    table: &str,
    rowid: i64,
) -> Result<Option<RowSnapshot>, sqlx::Error> {
    let snapshot = match table {
        "task_records" => TaskRecord::find_by_rowid(db.pool(), rowid)
            .await?
            .map(|task| {
                indexes.record_task(task.id, task.project_id);
                indexes.track_task_rowid(rowid, task.id);
                RowSnapshot {
                    collection: "tasks",
                    id: task.id,
                    value: serde_json::to_value(&task).unwrap_or(Value::Null),
                }
            }),
        "task_runs" => match TaskRun::find_by_rowid(db.pool(), rowid).await? {
            Some(run) => match resolve_project_id(indexes, db, run.task_id).await? {
                Some(project_id) => {
                    indexes.record_run(run.id, run.task_id, project_id);
                    indexes.track_run_rowid(rowid, run.id);
                    let payload = TaskRunEventValue::new(run, project_id);
                    Some(RowSnapshot {
                        collection: "task_runs",
                        id: payload.run.id,
                        value: serde_json::to_value(&payload).unwrap_or(Value::Null),
                    })
                }
                None => None,
            },
            None => None,
        },
        "task_sessions" => TaskSession::find_by_rowid(db.pool(), rowid)
            .await?
            .map(|session| {
                indexes.record_session(session.id, session.task_id);
                indexes.track_session_rowid(rowid, session.id);
                RowSnapshot {
                    collection: "task_sessions",
                    id: session.id,
                    value: serde_json::to_value(&session).unwrap_or(Value::Null),
                }
            }),
        "task_drafts" => match TaskDraft::find_by_rowid(db.pool(), rowid).await? {
            Some(draft) => match resolve_project_id(indexes, db, draft.task_id).await? {
                Some(project_id) => {
                    indexes.record_draft(draft.id, project_id);
                    indexes.track_draft_rowid(rowid, draft.id);
                    let payload = TaskDraftEventValue::new(draft, project_id);
                    Some(RowSnapshot {
                        collection: "task_drafts",
                        id: payload.draft.id,
                        value: serde_json::to_value(&payload).unwrap_or(Value::Null),
                    })
                }
                None => None,
            },
            None => None,
        },
        "session_queue" => SessionQueueItem::find_by_rowid(db.pool(), rowid)
            .await?
            .map(|item| {
                indexes.record_queued(item.id, item.task_id);
                RowSnapshot {
                    collection: "session_queue",
                    id: item.id,
                    value: serde_json::to_value(&item).unwrap_or(Value::Null),
                }
            }),
        _ => None,
    };
    Ok(snapshot)
}

async fn resolve_project_id(
    indexes: &EventIndexes,
    db: &DBService,
    task_id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    if let Some(project) = indexes.project_for_task(&task_id) {
        return Ok(Some(project));
    }
    let project = TaskRecord::find_by_id(db.pool(), task_id)
        .await?
        .map(|task| task.project_id);
    if let Some(project_id) = project {
        indexes.record_task(task_id, project_id);
    }
    Ok(project)
}

fn format_sqlite_op(op: SqliteOperation) -> &'static str {
    match op {
        SqliteOperation::Insert => "insert",
        SqliteOperation::Update => "update",
        SqliteOperation::Delete => "delete",
        SqliteOperation::Unknown(_) => "unknown",
    }
}

fn remove_patch(category: &str, id: Uuid) -> Patch {
    Patch(vec![PatchOperation::Remove(RemoveOperation {
        path: format!("/{}/{}", category, escape_segment(&id.to_string())),
    })])
}

fn escape_segment(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

async fn fetch_row_mappings(
    pool: &Pool<Sqlite>,
    table: &str,
) -> Result<Vec<(i64, Uuid)>, SqlxError> {
    let query = format!("SELECT rowid, id FROM {table}");
    let rows = sqlx::query(&query).fetch_all(pool).await?;
    let mut mappings = Vec::with_capacity(rows.len());
    for row in rows {
        let rowid: i64 = row.try_get("rowid")?;
        let id: Uuid = row.try_get("id")?;
        mappings.push((rowid, id));
    }
    Ok(mappings)
}

#[derive(Debug, Serialize)]
struct TaskRunEventValue {
    #[serde(flatten)]
    pub run: TaskRun,
    project_id: Uuid,
}

impl TaskRunEventValue {
    fn new(run: TaskRun, project_id: Uuid) -> Self {
        Self { run, project_id }
    }
}

#[derive(Debug, Serialize)]
struct TaskDraftEventValue {
    #[serde(flatten)]
    pub draft: TaskDraft,
    project_id: Uuid,
}

impl TaskDraftEventValue {
    fn new(draft: TaskDraft, project_id: Uuid) -> Self {
        Self { draft, project_id }
    }
}

/// Parse a hub entry as a single-op JSON Patch targeting `/{collection}/{id}`
/// and return the parsed op + id. Multi-op patches and non-matching paths
/// return `None`.
fn parse_collection_patch(entry: &LogEntry, collection: &str) -> Option<(PatchOperation, Uuid)> {
    let LogEntry::JsonPatch(patch_value) = entry else {
        return None;
    };
    let patch = serde_json::from_value::<Patch>(patch_value.clone()).ok()?;
    let op = patch.0.first()?;
    let rest = get_patch_path(op)
        .strip_prefix("/")?
        .strip_prefix(collection)?
        .strip_prefix("/")?;
    let uuid_str = rest.split('/').next().unwrap_or("");
    let id = Uuid::parse_str(uuid_str).ok()?;
    Some((op.clone(), id))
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

/// A hub entry as the sidebar stream sends it: a change to a session carries
/// its [`sidebar_value`], archived or not. An archive therefore arrives as the
/// archived session with its `archive_reason`, which tells it apart from a
/// deletion (a removal); clients drop archived sessions from their list.
/// Every other entry passes unchanged.
fn sidebar_change(entry: LogEntry) -> LogEntry {
    let Some((operation, id)) = parse_collection_patch(&entry, "tasks") else {
        return entry;
    };
    let value = match operation {
        PatchOperation::Add(AddOperation { value, .. })
        | PatchOperation::Replace(ReplaceOperation { value, .. }) => value,
        _ => return entry,
    };
    LogEntry::from(Patch(vec![PatchOperation::Replace(ReplaceOperation {
        path: format!("/tasks/{}", escape_segment(&id.to_string())),
        value: sidebar_value(value),
    })]))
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

/// Live tail of the shared event hub for one snapshot+patch stream.
///
/// Two correctness guarantees the naive `BroadcastStream + filter_map` chain
/// did not provide:
/// - The receiver must be created *before* the caller reads its snapshot
///   (callers do this; the receiver is passed in), so no event can fall into
///   the gap between the snapshot read and the subscription.
/// - When this receiver falls behind the broadcast buffer (`Lagged`), the
///   missed events are unrecoverable — silently continuing desyncs every
///   client on this socket until reconnect. Instead, drop the stale backlog
///   (`resubscribe` points at the tail) and emit a fresh full snapshot, which
///   supersedes whatever was lost.
fn live_stream_with_resync<F, S, Fut, E>(
    rx: tokio::sync::broadcast::Receiver<LogEntry>,
    filter: F,
    resnapshot: S,
) -> futures::stream::BoxStream<'static, Result<LogEntry, std::io::Error>>
where
    F: Fn(&LogEntry) -> bool + Send + 'static,
    S: Fn() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<E, EventError>> + Send,
    E: SnapshotEntries,
{
    use futures::StreamExt;
    use tokio::sync::broadcast::error::RecvError;

    futures::stream::unfold(
        (rx, filter, resnapshot),
        |(mut rx, filter, resnapshot)| async move {
            loop {
                match rx.recv().await {
                    Ok(entry) => {
                        if filter(&entry) {
                            return Some((
                                futures::stream::iter(vec![Ok(entry)]),
                                (rx, filter, resnapshot),
                            ));
                        }
                    }
                    Err(RecvError::Lagged(missed)) => {
                        tracing::warn!(missed, "event stream lagged; resyncing from snapshot");
                        rx = rx.resubscribe();
                        let snapshot = match resnapshot().await {
                            Ok(entries) => entries.into_entries().into_iter().map(Ok).collect(),
                            Err(error) => vec![Err(std::io::Error::other(error))],
                        };
                        return Some((futures::stream::iter(snapshot), (rx, filter, resnapshot)));
                    }
                    Err(RecvError::Closed) => return None,
                }
            }
        },
    )
    .flatten()
    .boxed()
}

impl EventService {
    /// Stream tasks for a specific project with initial snapshot + live updates
    pub async fn stream_tasks_raw(
        &self,
        project_id: Uuid,
    ) -> Result<futures::stream::BoxStream<'static, Result<LogEntry, std::io::Error>>, EventError>
    {
        use futures::StreamExt;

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
        let rx = self.resources.msg_store.subscribe();
        let initial_msg = make_snapshot().await?;

        let indexes = self.resources.indexes.clone();
        let filter = move |entry: &LogEntry| -> bool {
            match parse_collection_patch(entry, "tasks") {
                Some((op, task_id)) => {
                    matches!(op, PatchOperation::Remove(_))
                        || indexes.project_for_task(&task_id) == Some(project_id)
                }
                None => !matches!(entry, LogEntry::JsonPatch(_)),
            }
        };

        let initial_stream = futures::stream::once(async move { Ok(initial_msg) });
        Ok(initial_stream
            .chain(live_stream_with_resync(rx, filter, make_snapshot))
            .boxed())
    }

    /// Stream every unarchived session across all projects: a snapshot, then
    /// live updates.
    ///
    /// Unlike [`EventService::stream_tasks_raw`], no project filter is applied.
    /// Each task value carries its `project_id`, so the cross-project sidebar
    /// can render and route without a per-project subscription. The snapshot
    /// omits archived sessions, so it is the size of the live work rather than
    /// of the whole history; a session archived later arrives as the archived
    /// session (see [`sidebar_change`]). No message outgrows a stream
    /// message however much live work there is: each session is bounded by
    /// [`sidebar_value`] and the snapshot is sent in bounded parts
    /// ([`log_types::collection_snapshot`]).
    pub async fn stream_all_tasks_raw(
        &self,
    ) -> Result<futures::stream::BoxStream<'static, Result<LogEntry, std::io::Error>>, EventError>
    {
        use futures::StreamExt;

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
        let rx = self.resources.msg_store.subscribe();
        let initial = make_snapshot().await?;

        let filter = |entry: &LogEntry| -> bool {
            match entry {
                LogEntry::JsonPatch(_) => parse_collection_patch(entry, "tasks").is_some(),
                _ => true,
            }
        };

        Ok(futures::stream::iter(initial.into_iter().map(Ok))
            .chain(
                live_stream_with_resync(rx, filter, make_snapshot)
                    .map(|entry| entry.map(sidebar_change)),
            )
            .boxed())
    }

    /// Stream task runs for a specific task with initial snapshot + live updates
    pub async fn stream_task_runs_raw(
        &self,
        task_id: Uuid,
    ) -> Result<futures::stream::BoxStream<'static, Result<LogEntry, std::io::Error>>, EventError>
    {
        use futures::StreamExt;

        let pool = self.db.pool().clone();
        let make_snapshot = move || {
            let pool = pool.clone();
            async move {
                let runs = TaskRun::list_by_task_id(&pool, task_id).await?;
                let project_id = TaskRecord::find_by_id(&pool, task_id)
                    .await?
                    .map(|t| t.project_id);

                let mut runs_map = serde_json::Map::new();
                for run in &runs {
                    if let Some(project_id) = project_id {
                        let payload = TaskRunEventValue::new(run.clone(), project_id);
                        runs_map.insert(run.id.to_string(), serde_json::to_value(&payload)?);
                    }
                }
                Ok(LogEntry::from(Patch(vec![PatchOperation::Replace(
                    ReplaceOperation {
                        path: "/task_runs".to_string(),
                        value: Value::Object(runs_map),
                    },
                )])))
            }
        };

        // Subscribe before the snapshot read so nothing falls in between.
        let rx = self.resources.msg_store.subscribe();
        let initial_msg = make_snapshot().await?;

        let indexes = self.resources.indexes.clone();
        let filter = move |entry: &LogEntry| -> bool {
            match parse_collection_patch(entry, "task_runs") {
                Some((op, run_id)) => {
                    let run_task = indexes.task_for_run(&run_id);
                    if matches!(op, PatchOperation::Remove(_)) {
                        run_task.is_none() || run_task == Some(task_id)
                    } else {
                        run_task == Some(task_id)
                    }
                }
                None => !matches!(entry, LogEntry::JsonPatch(_)),
            }
        };

        let initial_stream = futures::stream::once(async move { Ok(initial_msg) });
        Ok(initial_stream
            .chain(live_stream_with_resync(rx, filter, make_snapshot))
            .boxed())
    }

    /// Stream task sessions for a specific task with initial snapshot + live updates
    pub async fn stream_task_sessions_raw(
        &self,
        task_id: Uuid,
    ) -> Result<futures::stream::BoxStream<'static, Result<LogEntry, std::io::Error>>, EventError>
    {
        use futures::StreamExt;

        let pool = self.db.pool().clone();
        let make_snapshot = move || {
            let pool = pool.clone();
            async move {
                let sessions = TaskSession::list_by_task_id(&pool, task_id).await?;
                let mut sessions_map = serde_json::Map::new();
                for session in &sessions {
                    sessions_map.insert(session.id.to_string(), serde_json::to_value(session)?);
                }
                Ok(LogEntry::from(Patch(vec![PatchOperation::Replace(
                    ReplaceOperation {
                        path: "/task_sessions".to_string(),
                        value: Value::Object(sessions_map),
                    },
                )])))
            }
        };

        // Subscribe before the snapshot read so nothing falls in between.
        let rx = self.resources.msg_store.subscribe();
        let initial_msg = make_snapshot().await?;

        let indexes = self.resources.indexes.clone();
        let filter = move |entry: &LogEntry| -> bool {
            match parse_collection_patch(entry, "task_sessions") {
                Some((op, session_id)) => {
                    let session_task = indexes.task_for_session(&session_id);
                    if matches!(op, PatchOperation::Remove(_)) {
                        session_task.is_none() || session_task == Some(task_id)
                    } else {
                        session_task == Some(task_id)
                    }
                }
                None => !matches!(entry, LogEntry::JsonPatch(_)),
            }
        };

        let initial_stream = futures::stream::once(async move { Ok(initial_msg) });
        Ok(initial_stream
            .chain(live_stream_with_resync(rx, filter, make_snapshot))
            .boxed())
    }

    /// Stream one session's queue with initial snapshot + live updates.
    pub async fn stream_session_queue_raw(
        &self,
        task_id: Uuid,
    ) -> Result<futures::stream::BoxStream<'static, Result<LogEntry, std::io::Error>>, EventError>
    {
        use futures::StreamExt;

        let pool = self.db.pool().clone();
        let make_snapshot = move || {
            let pool = pool.clone();
            async move {
                let items = SessionQueueItem::list_by_task(&pool, task_id).await?;
                let mut items_map = serde_json::Map::new();
                for item in &items {
                    items_map.insert(item.id.to_string(), serde_json::to_value(item)?);
                }
                Ok(LogEntry::from(Patch(vec![PatchOperation::Replace(
                    ReplaceOperation {
                        path: "/session_queue".to_string(),
                        value: Value::Object(items_map),
                    },
                )])))
            }
        };

        // Subscribe before the snapshot read so nothing falls in between.
        let rx = self.resources.msg_store.subscribe();
        let initial_msg = make_snapshot().await?;

        let indexes = self.resources.indexes.clone();
        let filter = move |entry: &LogEntry| -> bool {
            match parse_collection_patch(entry, "session_queue") {
                Some((op, item_id)) => {
                    let item_task = indexes.task_for_queued(&item_id);
                    if matches!(op, PatchOperation::Remove(_)) {
                        item_task.is_none() || item_task == Some(task_id)
                    } else {
                        item_task == Some(task_id)
                    }
                }
                None => !matches!(entry, LogEntry::JsonPatch(_)),
            }
        };

        let initial_stream = futures::stream::once(async move { Ok(initial_msg) });
        Ok(initial_stream
            .chain(live_stream_with_resync(rx, filter, make_snapshot))
            .boxed())
    }

    /// Stream task drafts for a specific project with initial snapshot + live updates
    pub async fn stream_task_drafts_raw(
        &self,
        project_id: Uuid,
    ) -> Result<futures::stream::BoxStream<'static, Result<LogEntry, std::io::Error>>, EventError>
    {
        use futures::StreamExt;

        let pool = self.db.pool().clone();
        let snapshot_indexes = self.resources.indexes.clone();
        let make_snapshot = move || {
            let pool = pool.clone();
            let indexes = snapshot_indexes.clone();
            async move {
                let drafts = TaskDraft::list_all(&pool).await?;
                let mut drafts_map = serde_json::Map::new();
                for draft in &drafts {
                    if let Some(proj_id) = indexes.project_for_task(&draft.task_id) {
                        if proj_id == project_id {
                            let payload = TaskDraftEventValue::new(draft.clone(), proj_id);
                            drafts_map
                                .insert(draft.id.to_string(), serde_json::to_value(&payload)?);
                        }
                    }
                }
                Ok(LogEntry::from(Patch(vec![PatchOperation::Replace(
                    ReplaceOperation {
                        path: "/task_drafts".to_string(),
                        value: Value::Object(drafts_map),
                    },
                )])))
            }
        };

        // Subscribe before the snapshot read so nothing falls in between.
        let rx = self.resources.msg_store.subscribe();
        let initial_msg = make_snapshot().await?;

        let indexes = self.resources.indexes.clone();
        let filter = move |entry: &LogEntry| -> bool {
            match parse_collection_patch(entry, "task_drafts") {
                Some((op, draft_id)) => {
                    matches!(op, PatchOperation::Remove(_))
                        || indexes.draft_projects.read().get(&draft_id).copied() == Some(project_id)
                }
                None => !matches!(entry, LogEntry::JsonPatch(_)),
            }
        };

        let initial_stream = futures::stream::once(async move { Ok(initial_msg) });
        Ok(initial_stream
            .chain(live_stream_with_resync(rx, filter, make_snapshot))
            .boxed())
    }
}

/// Helper to extract path from PatchOperation
fn get_patch_path(op: &PatchOperation) -> &str {
    match op {
        PatchOperation::Add(o) => &o.path,
        PatchOperation::Remove(o) => &o.path,
        PatchOperation::Replace(o) => &o.path,
        PatchOperation::Move(o) => &o.path,
        PatchOperation::Copy(o) => &o.path,
        PatchOperation::Test(o) => &o.path,
    }
}

const READ_BACK_YIELDS: usize = 8;
const READ_BACK_SLEEPS: usize = 8;
const READ_BACK_SLEEP: std::time::Duration = std::time::Duration::from_millis(1);
async fn wait_until_deleted(db: &DBService, table: &'static str, id: Uuid) {
    let query = format!("SELECT EXISTS (SELECT 1 FROM {table} WHERE id = ?)");
    for attempt in 0..READ_BACK_YIELDS + READ_BACK_SLEEPS {
        match sqlx::query_scalar::<_, bool>(&query)
            .bind(id)
            .fetch_one(db.pool())
            .await
        {
            Ok(true) => back_off(attempt).await,
            Ok(false) => return,
            Err(err) => {
                error!(table, %id, "deleted row could not be read back: {err}");
                return;
            }
        }
    }
}

async fn back_off(attempt: usize) {
    if attempt < READ_BACK_YIELDS {
        tokio::task::yield_now().await;
    } else {
        tokio::time::sleep(READ_BACK_SLEEP).await;
    }
}
