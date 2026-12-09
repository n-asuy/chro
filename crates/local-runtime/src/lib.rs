use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
};

use approvals::Approvals;
use async_trait::async_trait;
use config::{Config, ConfigService};
use db::types::RunStatus;
use db::DBService;
use events::MsgStore;
use events::{EventResources, EventService};
use executors::ExecutorConfigs;
use file_search_cache::FileSearchCache;
use filesystem::FilesystemService;
use futures::stream::BoxStream;
use futures::{stream, StreamExt};
use git::GitService;
use image::ImageService;
use log_types::LogEntry;
use runtime::{container::ContainerService, MsgStoreMap, Runtime, RuntimeError, RuntimeOptions};
use tokio::sync::RwLock;
use tokio_stream::wrappers::BroadcastStream;
use tracing::info;
use uuid::Uuid;
use worktree::WorktreeManager;

mod archived_worktree_limit;
mod automation_scheduler;
pub mod cloud;
mod container;
pub use container::{CloudResolution, CloudResultChanges, CloudResultChoice};
pub mod credentials;
mod housekeeping;
pub(crate) mod log_writer;
mod merge_auto_archive;
pub mod remote_host;
mod run_replay;
mod session_processes;
pub mod session_tokens;
mod transcript;
mod worktree_reclaim;
pub use archived_worktree_limit::{
    ArchivedWorktreeLimit, ArchivedWorktreeReport, ArchivedWorktreeUsage, KeepReason, KeptWorktree,
};
use container::LocalContainerService;
use housekeeping::spawn_housekeeping_tasks;
pub use merge_auto_archive::{
    GhCli, MergeArchiveOutcome, MergeAutoArchive, PullRequestSource, PullRequestState,
};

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
    user_id: String,
    db: DBService,
    git: GitService,
    worktree: WorktreeManager,
    image: ImageService,
    filesystem: FilesystemService,
    config: Arc<RwLock<Config>>,
    config_service: ConfigService,
    msg_stores: MsgStoreMap,
    events: EventService,
    approvals: Approvals<MsgStore>,
    file_search_cache: Arc<FileSearchCache>,
    normalized_log_cache: Arc<RwLock<NormalizedLogReplayCache>>,
    container: LocalContainerService,
    worktree_watchers: filesystem::WorktreeWatcherService,
    git_state_watchers: filesystem::GitStateWatcherService,
    /// Repos whose search cache is already invalidated by a git-state
    /// subscription; guards against spawning duplicate listeners.
    search_cache_watches: Arc<std::sync::Mutex<HashSet<PathBuf>>>,
    /// Directory holding the resolved database. Roots that must stay stable
    /// for every process sharing this database (like the chats root) are
    /// derived from it rather than from build-time paths.
    data_dir: PathBuf,
    session_sweeper: session_processes::SessionSweeper,
    archived_worktree_limit: ArchivedWorktreeLimit,
    merge_auto_archive: MergeAutoArchive,
}

impl LocalRuntime {
    /// Persistent root for general-purpose ("scratch") chats, next to the
    /// database so every build sharing that database agrees on it. Each chat
    /// runs in a per-task subfolder underneath.
    pub fn chats_root(&self) -> PathBuf {
        self.data_dir.join("chats")
    }
    /// Whether any of the runs' logs holds any of `texts` (newest run first).
    pub async fn run_logs_mention(
        &self,
        run_ids: &[Uuid],
        texts: &[&str],
    ) -> std::io::Result<bool> {
        self.container.run_logs_mention(run_ids, texts).await
    }
    /// Whether `path` lies in a checkout a cloud turn holds: its state was sent
    /// to the machine and the result comes back into it, so it takes no writes.
    pub fn cloud_holds(&self, path: &std::path::Path) -> bool {
        self.container.cloud_holds(path)
    }
    pub async fn resolve_cloud_result(
        &self,
        run_id: Uuid,
        choice: CloudResultChoice,
    ) -> Result<CloudResolution, runtime::container::ContainerError> {
        self.container.resolve_cloud_result(run_id, choice).await
    }
    pub async fn cloud_result_changes(
        &self,
        run_id: Uuid,
    ) -> Result<CloudResultChanges, runtime::container::ContainerError> {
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
    /// Keep `run_id` open with no agent: a live log store that starts with
    /// the run's logged conversation, replayed as for a finished run, and the
    /// orphan sweep treats it as running. Only a parity fixture's server
    /// holds runs.
    pub async fn hold_run(&self, run_id: Uuid) -> Result<(), RuntimeError> {
        let raw = self.container.fetch_logs(run_id).await?;
        let run = db::models::TaskRun::find_by_id(self.db.pool(), run_id).await?;
        let history =
            tokio::task::spawn_blocking(move || run_replay::replay_run(run.as_ref(), &raw))
                .await
                .map_err(|error| RuntimeError::Io(std::io::Error::other(error)))?;
        self.container.hold_run(run_id, history).await;
        Ok(())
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

#[async_trait]
impl Runtime for LocalRuntime {
    async fn bootstrap(options: RuntimeOptions) -> Result<Self, RuntimeError> {
        let RuntimeOptions { user_id, db_path } = options;
        let event_resources = EventResources::new();

        let resolved_db_path = db_path.clone().unwrap_or_else(DBService::default_path);
        let logs_dir = resolved_db_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("logs");

        analytics::dev::record_startup("db_hook_pool_open_started");
        let hook_service = if let Some(ref path) = db_path {
            DBService::new_with_path(path).await?
        } else {
            DBService::new().await?
        };
        analytics::dev::record_startup("db_hook_pool_open_finished");
        let hook = EventService::create_hook(&event_resources, hook_service.clone());
        analytics::dev::record_startup("db_primary_pool_open_started");
        let db = if let Some(ref path) = db_path {
            DBService::new_with_path_and_hook(path, hook).await?
        } else {
            DBService::new_with_hook(hook).await?
        };
        analytics::dev::record_startup("db_primary_pool_open_finished");

        let git = GitService::new();
        let worktree = WorktreeManager::new(None);
        let image = ImageService::new(db.pool().clone())?;
        let filesystem = FilesystemService::new();
        let config_path = Self::resolve_config_path();
        let config_service = ConfigService::new(config_path);
        let config = Arc::new(RwLock::new(config_service.load()?));
        let msg_stores = Arc::new(RwLock::new(HashMap::new()));
        let approvals = Approvals::new(msg_stores.clone());
        let file_search_cache = Arc::new(FileSearchCache::new());
        let normalized_log_cache = Arc::new(RwLock::new(NormalizedLogReplayCache::default()));
        let events = EventService::new(db.clone(), event_resources);
        analytics::dev::record_startup("event_hydrate_started");
        events.hydrate().await?;
        analytics::dev::record_startup("event_hydrate_finished");
        let worktree_watchers = filesystem::WorktreeWatcherService::default();
        let git_state_watchers = filesystem::GitStateWatcherService::default();
        let container = LocalContainerService::new(
            db.clone(),
            git.clone(),
            msg_stores.clone(),
            config.clone(),
            approvals.clone(),
            logs_dir,
            worktree_watchers.clone(),
        );
        let runtime = Self {
            user_id,
            db,
            git,
            worktree,
            image,
            filesystem,
            config,
            config_service: config_service.clone(),
            msg_stores,
            events,
            approvals,
            file_search_cache,
            normalized_log_cache,
            container,
            worktree_watchers,
            git_state_watchers,
            search_cache_watches: Arc::new(std::sync::Mutex::new(HashSet::new())),
            session_sweeper: session_processes::SessionSweeper::default(),
            archived_worktree_limit: ArchivedWorktreeLimit::default(),
            merge_auto_archive: MergeAutoArchive::default(),
            data_dir: resolved_db_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf(),
        };

        runtime.start_background_housekeeping();

        // Settle from the broker's completion moment: when a run finishes
        // (after its auto-commit), the delegating session gets its handoff
        // edge and wake, and the finished session takes its next queued
        // message. Wired here because the container cannot depend on the
        // runtime it lives in.
        {
            let hook_runtime = runtime.clone();
            runtime
                .container
                .set_run_finished_hook(Arc::new(move |run_id| {
                    let hook_runtime = hook_runtime.clone();
                    tokio::spawn(async move {
                        if let Err(err) = runtime::TaskService::new(&hook_runtime)
                            .settle_after_run(run_id)
                            .await
                        {
                            tracing::warn!(
                                %run_id,
                                error = %err,
                                "post-run settlement failed"
                            );
                        }
                        // The agent may have opened a pull request (`gh pr
                        // create`): track it so its mark and the archive
                        // after its merge work.
                        if let Err(err) = hook_runtime
                            .merge_auto_archive
                            .discover_pull_request(&hook_runtime, run_id, &GhCli::default())
                            .await
                        {
                            tracing::warn!(
                                %run_id,
                                error = %err,
                                "pull request discovery failed"
                            );
                        }
                    });
                }))
                .await;
        }

        // Early-wake half of the same loop: when a delegated child suspends on
        // an approval, rouse the delegating session so it can respond. Without
        // this the gated child never completes and the barrier above never
        // fires.
        {
            let hook_runtime = runtime.clone();
            runtime
                .container
                .set_approval_pending_hook(Arc::new(move |run_id, approval_id, tool_name| {
                    let hook_runtime = hook_runtime.clone();
                    tokio::spawn(async move {
                        if let Err(err) = runtime::TaskService::new(&hook_runtime)
                            .notify_delegation_approval_pending(run_id, approval_id, tool_name)
                            .await
                        {
                            tracing::warn!(
                                %run_id,
                                error = %err,
                                "delegation approval-pending wake failed"
                            );
                        }
                    });
                }))
                .await;
        }

        Ok(runtime)
    }

    fn user_id(&self) -> &str {
        &self.user_id
    }

    fn config(&self) -> &Arc<RwLock<Config>> {
        &self.config
    }

    fn db(&self) -> &DBService {
        &self.db
    }

    fn git(&self) -> &GitService {
        &self.git
    }

    fn worktree(&self) -> &WorktreeManager {
        &self.worktree
    }

    fn image(&self) -> &ImageService {
        &self.image
    }

    fn filesystem(&self) -> &FilesystemService {
        &self.filesystem
    }

    fn msg_stores(&self) -> &MsgStoreMap {
        &self.msg_stores
    }

    fn events(&self) -> &EventService {
        &self.events
    }

    fn approvals(&self) -> &Approvals<MsgStore> {
        &self.approvals
    }

    fn file_search_cache(&self) -> &Arc<FileSearchCache> {
        &self.file_search_cache
    }

    fn ensure_search_cache_watch(&self, repo_path: &Path) {
        self.ensure_search_cache_watch_inner(repo_path);
    }

    fn container(&self) -> &(dyn ContainerService + Send + Sync) {
        &self.container
    }

    fn held_by_cloud_turn(&self, path: &std::path::Path) -> bool {
        self.container.cloud_holds(path)
    }

    fn check_remote_host(&self, host: server_contract::RemoteHostId) -> Result<(), RuntimeError> {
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

    fn session_archived(&self, task_id: Uuid) {
        tracing::debug!(%task_id, "session archived; sweeping its processes");
        self.session_sweeper.wake();
    }

    fn session_merged(&self, task_id: Uuid) {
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

    async fn search_repository(
        &self,
        repo_path: &Path,
        needle: &str,
        limit: usize,
    ) -> Result<Vec<PathBuf>, RuntimeError> {
        let options = file_search_cache::SearchOptions::new(limit);
        self.ensure_search_cache_watch_inner(repo_path);
        let hits = self
            .file_search_cache
            .search(repo_path, needle, options)
            .await;
        Ok(hits
            .into_iter()
            .map(|hit| PathBuf::from(hit.path))
            .collect())
    }

    async fn append_logs(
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

    async fn fetch_logs(&self, task_run_id: Uuid) -> Result<Vec<LogEntry>, RuntimeError> {
        self.container
            .fetch_logs(task_run_id)
            .await
            .map_err(RuntimeError::from)
    }

    async fn release_task_run(&self, task_run_id: Uuid) {
        self.container.release_task_run(task_run_id).await;
        self.normalized_log_cache.write().await.remove(&task_run_id);
    }

    async fn stream_logs(
        &self,
        task_run_id: Uuid,
    ) -> Result<BoxStream<'static, Result<LogEntry, std::io::Error>>, RuntimeError> {
        let store = {
            let map = self.msg_stores.read().await;
            map.get(&task_run_id).cloned()
        };

        if let Some(store) = store {
            return Ok(store
                .history_plus_stream()
                .filter(|entry| {
                    futures::future::ready(matches!(
                        entry,
                        LogEntry::JsonPatch(_) | LogEntry::Finished
                    ))
                })
                .map(Ok)
                .boxed());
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

        // Normalization is CPU-bound and proportional to the log size (up to
        // MAX_RUN_LOG_BYTES), so it runs on the blocking pool: on the async
        // workers, concurrent replays starved live log streams and each other,
        // delaying a replay's first byte by tens of seconds under load.
        let entries =
            tokio::task::spawn_blocking(move || run_replay::replay_run(run.as_ref(), &raw_entries))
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

    async fn task_transcript_markdown(&self, task_id: Uuid) -> Result<String, RuntimeError> {
        self.task_transcript_markdown(task_id).await
    }

    async fn task_last_exchange(
        &self,
        task_id: Uuid,
    ) -> Result<runtime::LastExchange, RuntimeError> {
        self.task_last_exchange(task_id).await
    }

    async fn task_session_exchange(
        &self,
        task_id: Uuid,
        session_id: Uuid,
    ) -> Result<Option<runtime::LastExchange>, RuntimeError> {
        self.task_session_exchange(task_id, session_id).await
    }
}

impl LocalRuntime {
    /// Fall back to the recommended agent when the default one is not
    /// installed on this machine (a fresh profile, or the agent was removed),
    /// and persist it. A default that runs here is the person's choice, from
    /// the app or `chro settings`, and is kept. Detection looks agents up on
    /// `PATH`, so a server runs this only after merging the login-shell
    /// `PATH`; it is kept out of [`Runtime::bootstrap`] for that reason.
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
    /// [`Runtime::cleanup_orphan_executions`]: a run started before it would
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

    /// Raw worktree file change batches (dotfiles included), backed by the
    /// shared per-worktree watcher. Used by notification streams whose
    /// consumers care about dotfile paths too (e.g. `.claude/**` datasets).
    pub fn subscribe_worktree_changes(
        &self,
        worktree_path: PathBuf,
    ) -> tokio::sync::broadcast::Receiver<filesystem::WorktreeEventBatch> {
        self.worktree_watchers.subscribe(worktree_path)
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

    /// Keep `repo_path`'s file-search index fresh. On the first call per repo,
    /// spawn two listeners:
    /// - a git-state listener that refreshes the git-history ranking when this
    ///   worktree's HEAD moves (branch switch, commit; other worktrees' branch
    ///   moves are not HEAD moves here), deferred by the cache until HEAD
    ///   settles; the files a switch changes reach the index through the
    ///   worktree listener, so this never walks, and
    /// - a worktree file listener that queues a rebuild when uncommitted
    ///   creates/deletes/renames (or `.gitignore` edits) change the set of
    ///   file names, so a file an agent just wrote is searchable immediately
    ///   instead of after the next commit or cache TTL.
    fn ensure_search_cache_watch_inner(&self, repo_path: &Path) {
        {
            let mut watched = self.search_cache_watches.lock().unwrap();
            if !watched.insert(repo_path.to_path_buf()) {
                return;
            }
            analytics::dev::record(analytics::dev::DevEvent::backend(
                "search_cache_watch_started",
                serde_json::json!({"root": repo_path, "roots": watched.len()}),
            ));
        }

        use tokio::sync::broadcast::error::RecvError;

        let cache = self.file_search_cache.clone();
        let watchers = self.git_state_watchers.clone();
        let repo = repo_path.to_path_buf();
        tokio::spawn(async move {
            // Git dir resolution reads the filesystem; keep it off the workers.
            let subscription = tokio::task::spawn_blocking({
                let repo = repo.clone();
                move || watchers.subscribe(&repo)
            })
            .await
            .ok()
            .flatten();
            let Some(mut subscription) = subscription else {
                return;
            };

            loop {
                match subscription.receiver.recv().await {
                    Ok(batch) => {
                        if subscription
                            .relevant_kinds(&batch)
                            .contains(&filesystem::GitStateEventKind::HeadMoved)
                        {
                            cache.invalidate_history(&repo);
                        }
                    }
                    // Events were dropped; assume HEAD may have moved. File
                    // changes reach the index through the worktree listener,
                    // so only the history side needs refreshing.
                    Err(RecvError::Lagged(_)) => cache.invalidate_history(&repo),
                    Err(RecvError::Closed) => break,
                }
            }
        });

        let cache = self.file_search_cache.clone();
        let worktree_watchers = self.worktree_watchers.clone();
        let repo = repo_path.to_path_buf();
        tokio::spawn(async move {
            let mut receiver = worktree_watchers.subscribe(repo.clone());
            loop {
                match receiver.recv().await {
                    Ok(batch) => {
                        let changes = batch
                            .iter()
                            .map(|event| file_search_cache::WorktreeChange {
                                kind: match event.kind {
                                    filesystem::WorktreeEventKind::Created => {
                                        file_search_cache::WorktreeChangeKind::Created
                                    }
                                    filesystem::WorktreeEventKind::Modified => {
                                        file_search_cache::WorktreeChangeKind::Modified
                                    }
                                    filesystem::WorktreeEventKind::Deleted => {
                                        file_search_cache::WorktreeChangeKind::Deleted
                                    }
                                },
                                relative_path: event.relative_path.clone(),
                            })
                            .collect::<Vec<_>>();
                        cache.note_worktree_changes(&repo, &changes);
                    }
                    Err(RecvError::Lagged(_)) => cache.invalidate(&repo),
                    Err(RecvError::Closed) => break,
                }
            }
        });
    }

    /// Subscribe to workspace file change events, mapped into the workspace-tree
    /// shape (dotfiles hidden). Backed by the shared per-worktree watcher.
    pub fn subscribe_workspace_file_events(
        &self,
        workspace_path: PathBuf,
    ) -> BoxStream<'static, WorkspaceFileEvent> {
        let receiver = self.worktree_watchers.subscribe(workspace_path);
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
