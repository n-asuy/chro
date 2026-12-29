use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
};

use approvals::Approvals;
use config::{Config, ConfigService};
use db::types::RunStatus;
use db::DBService;
use events::EventService;
use executors::ExecutorConfigs;
use file_search_cache::FileSearchCache;
use filesystem::FilesystemService;
use futures::stream::BoxStream;
use futures::{future::BoxFuture, stream, StreamExt};
use git::GitService;
use image::ImageService;
use log_types::LogEntry;
use thiserror::Error;
use tokio::sync::RwLock;
use tokio_stream::wrappers::BroadcastStream;
use tracing::info;
use uuid::Uuid;
use worktree::WorktreeManager;

mod archived_worktree_limit;
mod automation_scheduler;
pub mod automations;
pub mod cloud;
pub mod commit_message;
mod container;
pub use container::{
    CloudResolution, CloudResultChanges, CloudResultChoice, ContainerError, RunContext, RunDriver,
    RunEnd, RunLog,
};
pub mod credentials;
mod delegation;
pub mod execution;
mod housekeeping;
pub(crate) mod log_writer;
mod merge_auto_archive;
pub mod perf;
pub mod plugins;
mod projects;
pub mod remote_host;
mod run_replay;
pub mod session_context;
mod session_processes;
pub mod session_tokens;
pub mod session_turns;
mod shared_workspace;
pub mod tasks;
mod transcript;
mod turn_admission;
pub mod workspace;
mod worktree_reclaim;
pub use archived_worktree_limit::{
    ArchivedWorktreeLimit, ArchivedWorktreeReport, ArchivedWorktreeUsage, KeepReason, KeptWorktree,
};
use container::LocalContainerService;
pub use execution::ExecutionStartParams;
use housekeeping::spawn_housekeeping_tasks;
pub use merge_auto_archive::{
    GhCli, MergeArchiveOutcome, MergeAutoArchive, PullRequestSource, PullRequestState,
};
pub use session_turns::{SendOutcome, WhenBusy};
pub use tasks::{
    ExecutionSessionStart, ForkOutcome, ForkWorkspace, MergeOutcome, MessageOptions, RebaseOutcome,
    SendTaskMessageParams, SessionDeletePlan, StartExecutionSessionParams, TaskMessageMode,
    TaskMessageStart, TaskRunBranchStatus, TaskRunTaskProject, TaskRunWithTask, TaskService,
};
pub use workspace::{canonicalize_path, ProjectFileService};

#[derive(Debug, Clone, Default)]
pub struct RuntimeOptions {
    pub db_path: Option<PathBuf>,
    /// Where general-purpose chats keep their folders; `None` keeps them in
    /// `chats` beside the database, so every server sharing a database
    /// agrees on it unless it is told otherwise.
    pub chats_dir: Option<PathBuf>,
}

#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error(transparent)]
    Git(#[from] git::GitServiceError),
    #[error(transparent)]
    Worktree(#[from] worktree::WorktreeError),
    #[error(transparent)]
    Image(#[from] image::ImageError),
    #[error(transparent)]
    Filesystem(#[from] filesystem::FilesystemError),
    #[error(transparent)]
    Config(#[from] config::ConfigError),
    #[error(transparent)]
    Events(#[from] events::EventError),
    #[error(transparent)]
    FileSearch(#[from] file_search_cache::FileSearchError),
    #[error(transparent)]
    Skills(#[from] skills::SkillError),
    #[error(transparent)]
    Container(#[from] ContainerError),
    #[error("task run not found: {0}")]
    TaskRunNotFound(Uuid),
    #[error("bad request: {0}")]
    BadRequest(&'static str),
    /// Input that failed validation, with the reason for the person who sent it.
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("not found: {0}")]
    NotFound(&'static str),
    #[error("unsupported operation: {0}")]
    Unsupported(&'static str),
    /// A turn is already in flight and the caller refused to queue behind it.
    #[error("session is busy: a turn is already in flight")]
    SessionBusy,
    /// A change to the session's queue was based on a queue that has since
    /// changed (a message started, arrived or was withdrawn).
    #[error("the session's queue changed; reload it and try again")]
    QueueChanged,
    /// A rebase whose only effect would be to drop a fork's starting point.
    #[error(
        "this session was forked from an earlier point and has no commits of its own yet, \
         so rebasing would replace that starting point with the base branch and nothing else. \
         Commit its work first, or start a new session on the base branch."
    )]
    RebaseWouldDiscardForkAnchor,
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

pub type MsgStoreMap = Arc<RwLock<HashMap<Uuid, Arc<events::MsgStore>>>>;

/// The most recent user prompt and assistant reply for a task, used by the
/// sidebar hover preview to show the last conversation turn. Either side is
/// `None` when that message type has not been produced yet.
#[derive(Debug, Default, Clone)]
pub struct LastExchange {
    pub user: Option<String>,
    pub assistant: Option<String>,
}

/// Event emitted when a file or directory in the workspace changes.
#[derive(Debug, Clone)]
pub struct WorkspaceFileEvent {
    pub event_type: WorkspaceFileEventType,
    pub relative_path: String,
    pub is_directory: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceFileEventType {
    Created,
    Modified,
    Deleted,
    Renamed,
}

const NORMALIZED_LOG_CACHE_CAPACITY: usize = 32;
const NORMALIZED_LOG_CACHE_BYTES: usize = 32 * 1024 * 1024;

struct CachedNormalizedLog {
    entries: Arc<Vec<LogEntry>>,
    bytes: usize,
}

#[derive(Default)]
struct NormalizedLogReplayCache {
    entries: HashMap<Uuid, CachedNormalizedLog>,
    order: VecDeque<Uuid>,
    total_bytes: usize,
}

impl NormalizedLogReplayCache {
    fn get(&self, task_run_id: &Uuid) -> Option<Arc<Vec<LogEntry>>> {
        self.entries
            .get(task_run_id)
            .map(|cached| cached.entries.clone())
    }

    fn insert(&mut self, task_run_id: Uuid, entries: Arc<Vec<LogEntry>>) {
        let bytes = entries.iter().fold(0usize, |total, entry| {
            total.saturating_add(entry.approx_bytes())
        });
        if let Some(previous) = self.entries.remove(&task_run_id) {
            self.total_bytes = self.total_bytes.saturating_sub(previous.bytes);
            self.order.retain(|id| id != &task_run_id);
        }

        if bytes > NORMALIZED_LOG_CACHE_BYTES {
            return;
        }

        self.entries
            .insert(task_run_id, CachedNormalizedLog { entries, bytes });
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.order.push_back(task_run_id);

        while self.entries.len() > NORMALIZED_LOG_CACHE_CAPACITY
            || self.total_bytes > NORMALIZED_LOG_CACHE_BYTES
        {
            if let Some(oldest) = self.order.pop_front() {
                if let Some(removed) = self.entries.remove(&oldest) {
                    self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
                }
            } else {
                break;
            }
        }
    }

    fn remove(&mut self, task_run_id: &Uuid) {
        if let Some(removed) = self.entries.remove(task_run_id) {
            self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            self.order.retain(|id| id != task_run_id);
        }
    }
}

/// Stream a shared replay, cloning one entry at a time as it is sent.
fn stream_shared_entries(
    entries: Arc<Vec<LogEntry>>,
) -> BoxStream<'static, Result<LogEntry, std::io::Error>> {
    stream::iter(0..entries.len())
        .map(move |index| Ok(entries[index].clone()))
        .boxed()
}

#[derive(Clone)]
pub struct LocalRuntime {
    db: DBService,
    git: GitService,
    worktree: WorktreeManager,
    image: ImageService,
    filesystem: FilesystemService,
    config: Arc<RwLock<Config>>,
    config_service: ConfigService,
    events: EventService,
    approvals: Approvals,
    file_search_cache: Arc<FileSearchCache>,
    normalized_log_cache: Arc<RwLock<NormalizedLogReplayCache>>,
    container: LocalContainerService,
    worktree_watchers: filesystem::WorktreeWatcherService,
    git_state_watchers: filesystem::GitStateWatcherService,
    /// Directory holding the resolved database. Roots that must stay stable
    /// for every process sharing this database (like the chats root) are
    /// derived from it rather than from build-time paths.
    chats_root: PathBuf,
    session_sweeper: session_processes::SessionSweeper,
    archived_worktree_limit: ArchivedWorktreeLimit,
    merge_auto_archive: MergeAutoArchive,
}

impl LocalRuntime {
    /// Close turn admission and count every pending, running or settling run.
    pub async fn quiesce(&self) -> Result<server_contract::QuiesceAcknowledgement, RuntimeError> {
        self.container
            .supervisor()
            .quiesce()
            .await
            .map_err(RuntimeError::from)
    }

    /// Reopen turn admission after an abandoned instance stop.
    pub async fn resume(&self) -> server_contract::ResumeAcknowledgement {
        self.container.supervisor().resume().await
    }

    /// Persistent root for general-purpose ("scratch") chats; see
    /// [`RuntimeOptions::chats_dir`]. Each chat runs in a per-task subfolder
    /// underneath.
    pub fn chats_root(&self) -> PathBuf {
        self.chats_root.clone()
    }
    /// Whether any of the runs' logs holds any of `texts` (newest run first).
    pub async fn run_logs_mention(
        &self,
        run_ids: &[Uuid],
        texts: &[&str],
    ) -> std::io::Result<bool> {
        self.container.run_logs_mention(run_ids, texts).await
    }
    pub async fn resolve_cloud_result(
        &self,
        run_id: Uuid,
        choice: CloudResultChoice,
    ) -> Result<CloudResolution, ContainerError> {
        self.container.resolve_cloud_result(run_id, choice).await
    }
    pub async fn cloud_result_changes(
        &self,
        run_id: Uuid,
    ) -> Result<CloudResultChanges, ContainerError> {
        self.container.cloud_result_changes(run_id).await
    }

    fn resolve_config_path() -> PathBuf {
        if let Ok(custom_path) = std::env::var("CHRO_CONFIG_PATH") {
            let mut resolved = PathBuf::from(custom_path);
            if resolved.is_dir() {
                resolved.push("config.json");
            }
            return resolved;
        }

        if let Ok(custom_dir) = std::env::var("CHRO_CONFIG_DIR") {
            let mut base = PathBuf::from(custom_dir);
            base.push("config.json");
            return base;
        }

        let mut base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
        base.push("chro");
        base.push("config.json");
        base
    }
    pub async fn cloud_log_page(
        &self,
        run_id: Uuid,
        cursor: u64,
    ) -> std::io::Result<(Vec<LogEntry>, u64, bool)> {
        self.container.cloud_log_page(run_id, cursor).await
    }
    pub fn cloud_repository_root(&self) -> PathBuf {
        self.container.cloud_repository_root()
    }
    pub async fn cloud_run_active(&self, run_id: Uuid) -> bool {
        self.container.cloud_run_active(run_id).await
    }
    /// The remote host registry.
    pub fn remote_hosts(&self) -> Arc<remote_host::RemoteHosts> {
        self.container.remote_hosts()
    }
    /// Replaces where remote hosts and their keys are kept (tests point it at
    /// their own file, credential store and timing).
    pub fn use_remote_hosts(&self, hosts: remote_host::RemoteHosts) {
        self.container.use_remote_hosts(hosts);
    }
    /// The connection of a running remote turn: `None` when the run is not
    /// one, `Some(None)` while its event stream is up, and `Some(Some(since))`
    /// after the stream dropped and the turn is polling the host.
    pub async fn remote_turn_disconnected_since(
        &self,
        run_id: Uuid,
    ) -> Option<Option<chrono::DateTime<chrono::Utc>>> {
        self.container
            .remote_turn_link(run_id)
            .await
            .map(|link| link.disconnected_since())
    }
    /// Polls a disconnected remote turn's host now; `false` when the run is
    /// not a running remote turn.
    pub async fn reconnect_remote_turn(&self, run_id: Uuid) -> bool {
        self.container.reconnect_remote_turn(run_id).await
    }
}

impl LocalRuntime {
    /// Open the database and every service, and start the background
    /// housekeeping.
    pub async fn bootstrap(options: RuntimeOptions) -> Result<Self, RuntimeError> {
        let RuntimeOptions { db_path, chats_dir } = options;

        let resolved_db_path = db_path.clone().unwrap_or_else(DBService::default_path);
        let logs_dir = resolved_db_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("logs");

        analytics::dev::record_startup("db_primary_pool_open_started");
        let db = if let Some(ref path) = db_path {
            DBService::new_with_path(path).await?
        } else {
            DBService::new().await?
        };
        analytics::dev::record_startup("db_primary_pool_open_finished");

        let git = GitService::new();
        let worktree = WorktreeManager::new(None, db.pool().clone());
        let image = ImageService::new(db.pool().clone())?;
        let filesystem = FilesystemService::new();
        let config_path = Self::resolve_config_path();
        let config_service = ConfigService::new(config_path);
        let config = Arc::new(RwLock::new(config_service.load()?));
        let events = EventService::new(db.clone());
        let approvals = Approvals::new(db.clone());
        let normalized_log_cache = Arc::new(RwLock::new(NormalizedLogReplayCache::default()));
        let worktree_watchers = filesystem::WorktreeWatcherService::default();
        let git_state_watchers = filesystem::GitStateWatcherService::default();
        let file_search_cache = Arc::new(FileSearchCache::new(
            Arc::new(worktree_watchers.clone()),
            git_state_watchers.clone(),
        ));
        let container = LocalContainerService::new(
            db.clone(),
            git.clone(),
            config.clone(),
            approvals.clone(),
            events.clone(),
            logs_dir,
            worktree_watchers.clone(),
        );
        let runtime = Self {
            db,
            git,
            worktree,
            image,
            filesystem,
            config,
            config_service: config_service.clone(),
            events,
            approvals,
            file_search_cache,
            normalized_log_cache,
            container,
            worktree_watchers,
            git_state_watchers,
            session_sweeper: session_processes::SessionSweeper::default(),
            archived_worktree_limit: ArchivedWorktreeLimit::default(),
            merge_auto_archive: MergeAutoArchive::default(),
            chats_root: chats_dir.unwrap_or_else(|| {
                resolved_db_path
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .join("chats")
            }),
        };

        runtime.start_background_housekeeping();
        runtime.start_delegation_waker();
        Ok(runtime)
    }

    pub fn config(&self) -> &Arc<RwLock<Config>> {
        &self.config
    }

    pub fn db(&self) -> &DBService {
        &self.db
    }

    pub fn git(&self) -> &GitService {
        &self.git
    }

    pub fn worktree(&self) -> &WorktreeManager {
        &self.worktree
    }

    pub fn image(&self) -> &ImageService {
        &self.image
    }

    pub fn filesystem(&self) -> &FilesystemService {
        &self.filesystem
    }

    /// The live store of every run that has one.
    pub fn msg_stores(&self) -> &MsgStoreMap {
        self.container.supervisor().stores()
    }

    pub fn events(&self) -> &EventService {
        &self.events
    }

    pub fn approvals(&self) -> &Approvals {
        &self.approvals
    }

    pub fn file_search_cache(&self) -> &Arc<FileSearchCache> {
        &self.file_search_cache
    }

    /// Whether `path` lies in a checkout a cloud turn holds: its state went to
    /// the cloud machine and the turn's result comes back into it, so nothing
    /// else may write there until the turn ends.
    pub fn held_by_cloud_turn(&self, path: &std::path::Path) -> bool {
        self.container.cloud_holds(path)
    }

    /// Whether a session can start on the remote host `host`: the host is
    /// configured here and turned on.
    pub fn check_remote_host(
        &self,
        host: server_contract::RemoteHostId,
    ) -> Result<(), RuntimeError> {
        let record = self
            .remote_hosts()
            .get(host)
            .map_err(RuntimeError::Other)?
            .ok_or(RuntimeError::BadRequest("The remote host does not exist"))?;
        if !record.enabled {
            return Err(RuntimeError::BadRequest(
                "The remote host is turned off in Settings",
            ));
        }
        Ok(())
    }

    /// The session was just archived: stop the background processes its
    /// agents started (dev servers, browsers, watchers). Archiving keeps the
    /// worktree, and a process left running in it would keep the archive
    /// limit from ever reclaiming it.
    pub fn session_archived(&self, task_id: Uuid) {
        tracing::debug!(%task_id, "session archived; sweeping its processes");
        self.session_sweeper.wake();
    }

    /// The session's work just merged (chro's own merge, or its pull request
    /// was seen merged). The runtime may archive it, per the user's setting.
    pub fn session_merged(&self, task_id: Uuid) {
        let runtime = self.clone();
        tokio::spawn(async move {
            match runtime
                .merge_auto_archive
                .archive_merged(&runtime, task_id)
                .await
            {
                Ok(outcome) => tracing::debug!(%task_id, ?outcome, "session merged"),
                Err(err) => {
                    tracing::warn!(%task_id, error = %err, "archive after a merge failed")
                }
            }
        });
    }

    pub async fn search_repository(
        &self,
        repo_path: &Path,
        needle: &str,
        limit: usize,
    ) -> Result<Vec<PathBuf>, RuntimeError> {
        let options = file_search_cache::SearchOptions::new(limit);
        let hits = self
            .file_search_cache
            .search(repo_path, needle, options)
            .await;
        Ok(hits
            .into_iter()
            .map(|hit| PathBuf::from(hit.path))
            .collect())
    }

    /// Add entries to a run's log.
    pub async fn append_logs(
        &self,
        task_run_id: Uuid,
        entries: &[LogEntry],
    ) -> Result<(), RuntimeError> {
        self.container
            .append_logs(task_run_id, entries)
            .await
            .map_err(RuntimeError::from)?;

        // New logs invalidate any replay cache for this run.
        self.normalized_log_cache.write().await.remove(&task_run_id);
        Ok(())
    }

    /// Fetch the entire log history of a run.
    pub async fn fetch_logs(&self, task_run_id: Uuid) -> Result<Vec<LogEntry>, RuntimeError> {
        self.container
            .fetch_logs(task_run_id)
            .await
            .map_err(RuntimeError::from)
    }

    /// Launch the run `params` names. Its row exists (pending) with its
    /// session; the runtime's supervisor owns it from here.
    pub async fn start_execution(&self, params: ExecutionStartParams) -> Result<(), RuntimeError> {
        self.container
            .start(self.clone(), params)
            .await
            .map_err(RuntimeError::from)
    }

    /// Ask a run to stop. The returned future resolves once the run is
    /// terminal: its process gone and its end recorded. A run still
    /// provisioning is cancelled before it launches.
    pub async fn stop_run(
        &self,
        task_run_id: Uuid,
    ) -> Result<BoxFuture<'static, ()>, RuntimeError> {
        self.container
            .supervisor()
            .stop(task_run_id)
            .await
            .map_err(RuntimeError::from)
    }

    /// A run whose provisioning failed before it launched: it fails with
    /// `reason`, which is all its conversation can show.
    pub async fn fail_unlaunched_run(&self, task_run_id: Uuid, reason: &str) {
        self.container
            .supervisor()
            .fail_unlaunched(task_run_id, reason)
            .await;
        if let Err(error) = self.wake_failed_starts(Some(task_run_id)).await {
            tracing::warn!(%error, "could not schedule failed start report");
        }
    }

    /// Register a run about to execute: its live log store first (clients
    /// follow a run's log as soon as its row reaches them, before it
    /// launches), then its row, pending, which puts its task in progress.
    pub async fn register_run(&self, run: &db::models::TaskRun) -> Result<(), RuntimeError> {
        self.container
            .supervisor()
            .register(run)
            .await
            .map_err(RuntimeError::from)
    }

    /// Drop the in-memory state of a run that will not execute: its session
    /// was deleted, or its provisioning failed. Streams following its log end;
    /// the log file stays on disk.
    pub async fn release_task_run(&self, task_run_id: Uuid) {
        self.container.supervisor().release(task_run_id).await;
        self.normalized_log_cache.write().await.remove(&task_run_id);
    }

    /// Stream a run's log: live while it runs, else its replayed
    /// conversation.
    pub async fn stream_logs(
        &self,
        task_run_id: Uuid,
    ) -> Result<BoxStream<'static, Result<LogEntry, std::io::Error>>, RuntimeError> {
        if let Some(live) = self.container.live_log_stream(task_run_id).await {
            return Ok(live);
        }

        let run = db::models::TaskRun::find_by_id(self.db.pool(), task_run_id)
            .await
            .ok()
            .flatten();
        let is_run_cacheable = run
            .as_ref()
            .map(|task_run| {
                matches!(
                    task_run.status,
                    RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled
                )
            })
            .unwrap_or(false);

        if is_run_cacheable {
            if let Some(cached_entries) = self.normalized_log_cache.read().await.get(&task_run_id) {
                return Ok(stream_shared_entries(cached_entries));
            }
        }

        let raw_entries = self.container.fetch_logs(task_run_id).await?;
        let failed_by_chro = run.as_ref().is_some_and(|run| run.failure.is_some());
        if raw_entries.is_empty() && !failed_by_chro {
            // An empty persisted replay is still authoritative. Ending with
            // the protocol marker lets clients distinguish it from a socket
            // that disappeared before history could be reconstructed.
            return Ok(stream::iter([Ok(LogEntry::Finished)]).boxed());
        }

        // The run's approvals are stored apart from its log; the replay
        // carries them as the live stream did.
        let approvals = self
            .approvals
            .list_for_run(task_run_id)
            .await
            .map_err(|error| RuntimeError::Other(error.into()))?
            .into_iter()
            .map(|record| record.patch())
            .collect::<Vec<_>>();

        // Normalization is CPU-bound and proportional to the log size (up to
        // MAX_RUN_LOG_BYTES), so it runs on the blocking pool: on the async
        // workers, concurrent replays starved live log streams and each other,
        // delaying a replay's first byte by tens of seconds under load.
        let entries = tokio::task::spawn_blocking(move || {
            let mut entries = run_replay::replay_run(run.as_ref(), &raw_entries);
            let end = entries.len().saturating_sub(1);
            entries.splice(end..end, approvals);
            entries
        })
        .await
        .map_err(|error| RuntimeError::Io(std::io::Error::other(error)))?;

        // Shared, never copied: a replay can be hundreds of MB, and the cache
        // and the stream must not each hold their own copy.
        let entries = Arc::new(entries);
        if is_run_cacheable {
            self.normalized_log_cache
                .write()
                .await
                .insert(task_run_id, Arc::clone(&entries));
        }

        Ok(stream_shared_entries(entries))
    }
}

impl LocalRuntime {
    /// Fall back to the recommended agent when the default one is not
    /// installed on this machine (a fresh profile, or the agent was removed),
    /// and persist it. A default that runs here is the person's choice, from
    /// the app or `chro settings`, and is kept. Detection looks agents up on
    /// `PATH`, so a server runs this only after merging the login-shell
    /// `PATH`; it is kept out of [`LocalRuntime::bootstrap`] for that reason.
    pub async fn apply_recommended_executor_profile(&self) -> Result<(), RuntimeError> {
        analytics::dev::record_startup("executor_profile_detect_started");
        let configs = ExecutorConfigs::get_cached();
        let current = self.config.read().await.executor_profile.clone();
        let recommended = if configs.is_available(&current).await {
            None
        } else {
            configs.get_recommended_executor_profile().await.ok()
        };
        analytics::dev::record_startup("executor_profile_detect_finished");
        let Some(recommended) = recommended else {
            return Ok(());
        };
        let mut config = self.config.write().await;
        // The default may have been chosen while detection ran.
        if config.executor_profile != current || config.executor_profile == recommended {
            return Ok(());
        }
        info!(executor = %recommended, "applying recommended executor profile");
        let mut updated = config.clone();
        updated.executor_profile = recommended;
        self.config_service
            .save(updated.clone())
            .map_err(RuntimeError::from)?;
        *config = updated;
        Ok(())
    }

    /// Run `params`' run with a driver of the caller's own, on this
    /// computer, under the same supervision as every run.
    pub async fn start_run_with(
        &self,
        params: ExecutionStartParams,
        driver: Box<dyn RunDriver>,
    ) -> Result<(), RuntimeError> {
        self.container
            .supervisor()
            .start(
                self.clone(),
                params,
                server_contract::ExecutionLocation::Computer,
                driver,
            )
            .await
            .map_err(RuntimeError::from)
    }

    /// A run's conversation as its persisted log replays it, ending with
    /// `Finished`.
    pub async fn replay_run_log(&self, run_id: Uuid) -> Result<Vec<LogEntry>, RuntimeError> {
        let raw = self.container.fetch_logs(run_id).await?;
        let run = db::models::TaskRun::find_by_id(self.db.pool(), run_id).await?;
        tokio::task::spawn_blocking(move || run_replay::replay_run(run.as_ref(), &raw))
            .await
            .map_err(|error| RuntimeError::Io(std::io::Error::other(error)))
    }

    /// At startup: fail the runs an earlier process left running, settle
    /// their sessions and close the approvals they waited on. The server
    /// calls this once, before it starts automations.
    pub async fn cleanup_orphan_executions(&self) -> Result<(), RuntimeError> {
        self.container.supervisor().sweep_orphans().await?;
        self.wake_failed_starts(None).await
    }

    pub async fn diff_base_blob(
        &self,
        run: &db::models::TaskRun,
        path: std::path::PathBuf,
        limit: usize,
    ) -> Result<git::DiffBlob, RuntimeError> {
        Ok(self.container.diff_base_blob(run, path, limit).await?)
    }

    pub async fn stream_diff(
        &self,
        task_run_id: Uuid,
        stats_only: bool,
    ) -> Result<BoxStream<'static, Result<LogEntry, std::io::Error>>, RuntimeError> {
        self.container
            .stream_diff(task_run_id, stats_only)
            .await
            .map_err(RuntimeError::from)
    }

    pub async fn stream_diff_scoped(
        &self,
        task_run_id: Uuid,
        stats_only: bool,
        scope: log_types::DiffScope,
    ) -> Result<BoxStream<'static, Result<LogEntry, std::io::Error>>, RuntimeError> {
        self.container
            .stream_diff_scoped(task_run_id, stats_only, scope)
            .await
            .map_err(RuntimeError::from)
    }

    /// Early-wake half of the delegation loop: when a delegated child's run
    /// asks for an approval, rouse the delegating session so it can answer.
    /// Without this the gated child never completes and the completion
    /// barrier never fires.
    fn start_delegation_waker(&self) {
        let runtime = self.clone();
        let mut approvals = self.approvals.subscribe();
        tokio::spawn(async move {
            use tokio::sync::broadcast::error::RecvError;
            loop {
                let record = match approvals.recv().await {
                    Ok(record) => record,
                    Err(RecvError::Lagged(missed)) => {
                        tracing::warn!(missed, "delegation waker missed approval changes");
                        continue;
                    }
                    Err(RecvError::Closed) => break,
                };
                if record.status != approvals::ApprovalStatus::Pending {
                    continue;
                }
                let runtime = runtime.clone();
                tokio::spawn(async move {
                    let run_id = record.request.task_run_id;
                    if let Err(err) = TaskService::new(&runtime)
                        .notify_delegation_approval_pending(
                            run_id,
                            record.request.id,
                            record.request.tool_name,
                        )
                        .await
                    {
                        tracing::warn!(%run_id, error = %err, "delegation approval-pending wake failed");
                    }
                });
            }
        });
    }

    /// Credentials of the turns currently running. The operator API resolves
    /// an agent's bearer token through this.
    pub fn session_tokens(&self) -> &session_tokens::SessionTokens {
        self.container.session_tokens()
    }

    /// Start once from the server with its fresh identity, after bootstrap.
    /// Library users do not sweep using a parent server's inherited markers.
    pub fn start_session_process_sweeper(&self, runtime_file: &Path, instance: &str) {
        self.session_sweeper
            .spawn(self.db().clone(), runtime_file, instance);
    }

    /// Complete a sweep using this runtime's explicitly registered server identity.
    /// Returns `None` for library runtimes that have not started a sweeper.
    pub async fn sweep_session_processes(&self) -> anyhow::Result<Option<usize>> {
        self.session_sweeper.sweep_now().await
    }

    /// Start firing scheduled automations. The server calls this once, after
    /// [`LocalRuntime::cleanup_orphan_executions`]: a run started before it would
    /// be taken for an orphan and failed.
    pub fn start_automations(&self) {
        automation_scheduler::spawn_automation_scheduler(self.clone());
    }

    /// The limit on the disk archived sessions' worktrees take.
    pub fn archived_worktree_limit(&self) -> &ArchivedWorktreeLimit {
        &self.archived_worktree_limit
    }

    /// The archive after a merge and its pull request poller.
    pub fn merge_auto_archive(&self) -> &MergeAutoArchive {
        &self.merge_auto_archive
    }

    fn start_background_housekeeping(&self) {
        spawn_housekeeping_tasks(self.clone());
        self.archived_worktree_limit.spawn(self.clone());
        self.merge_auto_archive.spawn(self.clone());
    }
}

impl LocalRuntime {
    pub async fn append_stdout(
        &self,
        task_run_id: Uuid,
        message: impl AsRef<str>,
    ) -> Result<(), RuntimeError> {
        self.container
            .append_stdout(task_run_id, message)
            .await
            .map_err(RuntimeError::from)?;
        self.normalized_log_cache.write().await.remove(&task_run_id);
        Ok(())
    }

    pub async fn update_config<F>(&self, mutator: F) -> Result<Config, RuntimeError>
    where
        F: FnOnce(&mut Config),
    {
        let mut guard = self.config.write().await;
        mutator(&mut guard);
        let snapshot = guard.clone();
        self.config_service
            .save(snapshot.clone())
            .map_err(RuntimeError::from)?;
        Ok(snapshot)
    }

    pub async fn current_config(&self) -> Config {
        self.config.read().await.clone()
    }

    /// Reads the config in place, for a caller that needs only part of it.
    pub async fn read_config<R>(&self, read: impl FnOnce(&Config) -> R) -> R {
        read(&*self.config.read().await)
    }

    /// Raw worktree file change batches (dotfiles included), backed by the
    /// shared per-worktree watcher. Used by notification streams whose
    /// consumers care about dotfile paths too (e.g. `.claude/**` datasets).
    pub fn subscribe_worktree_changes(
        &self,
        worktree_path: PathBuf,
    ) -> tokio::sync::broadcast::Receiver<filesystem::WorktreeEventBatch> {
        self.worktree_watchers
            .subscribe(worktree_path)
            .into_events()
    }

    /// The shared per-worktree watcher registry, for caches that keep their
    /// own root subscriptions.
    pub fn worktree_events(&self) -> Arc<dyn filesystem::WorktreeEventSource> {
        Arc::new(self.worktree_watchers.clone())
    }

    /// Git metadata state events for the worktree, or `None` when it is not a
    /// git repository. Resolves the git dir with blocking filesystem reads;
    /// call from a blocking-safe context.
    pub fn subscribe_git_state(
        &self,
        worktree_path: &Path,
    ) -> Option<filesystem::GitStateSubscription> {
        self.git_state_watchers.subscribe(worktree_path)
    }

    /// The shared git metadata watcher registry.
    pub fn git_state_watchers(&self) -> &filesystem::GitStateWatcherService {
        &self.git_state_watchers
    }

    /// Subscribe to workspace file change events, mapped into the workspace-tree
    /// shape (dotfiles hidden). Backed by the shared per-worktree watcher.
    pub fn subscribe_workspace_file_events(
        &self,
        workspace_path: PathBuf,
    ) -> BoxStream<'static, WorkspaceFileEvent> {
        let receiver = self
            .worktree_watchers
            .subscribe(workspace_path)
            .into_events();
        BroadcastStream::new(receiver)
            .flat_map(|result| {
                let events = match result {
                    Ok(batch) => batch
                        .iter()
                        .filter_map(convert_worktree_event)
                        .collect::<Vec<_>>(),
                    // Lagged: drop this gap; the next change refreshes the tree.
                    Err(_) => Vec::new(),
                };
                stream::iter(events)
            })
            .boxed()
    }
}

fn convert_worktree_event(event: &filesystem::WorktreeEvent) -> Option<WorkspaceFileEvent> {
    use filesystem::WorktreeEventKind;

    if event.relative_path.is_empty() {
        return None;
    }

    // Hide dotfiles and dot-directories from the workspace tree.
    if event.relative_path.starts_with('.') || event.relative_path.contains("/.") {
        return None;
    }

    let event_type = match event.kind {
        WorktreeEventKind::Created => WorkspaceFileEventType::Created,
        WorktreeEventKind::Modified => WorkspaceFileEventType::Modified,
        WorktreeEventKind::Deleted => WorkspaceFileEventType::Deleted,
    };

    Some(WorkspaceFileEvent {
        event_type,
        relative_path: event.relative_path.clone(),
        is_directory: event.is_dir,
    })
}

#[cfg(test)]
mod load_guard_tests {
    use super::*;

    #[test]
    fn normalized_log_cache_evicts_oldest_run_by_count() {
        let mut cache = NormalizedLogReplayCache::default();
        let ids: Vec<_> = (0..=NORMALIZED_LOG_CACHE_CAPACITY)
            .map(|_| Uuid::new_v4())
            .collect();
        for id in &ids {
            cache.insert(*id, Arc::new(vec![LogEntry::Finished]));
        }

        assert!(cache.get(&ids[0]).is_none());
        assert!(cache.get(ids.last().unwrap()).is_some());
        assert_eq!(cache.entries.len(), NORMALIZED_LOG_CACHE_CAPACITY);
        assert!(cache.total_bytes <= NORMALIZED_LOG_CACHE_BYTES);
    }

    #[test]
    fn normalized_log_cache_shares_the_replay_allocation() {
        let mut cache = NormalizedLogReplayCache::default();
        let id = Uuid::new_v4();
        let entries = Arc::new(vec![LogEntry::Finished]);
        cache.insert(id, Arc::clone(&entries));
        let cached = cache.get(&id).unwrap();
        assert!(Arc::ptr_eq(&entries, &cached));
    }

    #[test]
    fn normalized_log_cache_rejects_single_oversized_run() {
        let mut cache = NormalizedLogReplayCache::default();
        let id = Uuid::new_v4();
        cache.insert(
            id,
            Arc::new(vec![LogEntry::Stdout(
                "x".repeat(NORMALIZED_LOG_CACHE_BYTES),
            )]),
        );

        assert!(cache.get(&id).is_none());
        assert_eq!(cache.total_bytes, 0);
    }

    #[test]
    fn watcher_resync_marker_is_not_exposed_as_a_file() {
        let marker = filesystem::WorktreeEvent {
            kind: filesystem::WorktreeEventKind::Modified,
            relative_path: String::new(),
            is_dir: true,
        };
        assert!(convert_worktree_event(&marker).is_none());
    }
}
