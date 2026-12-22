//! Runs on this computer's server: where each turn runs, what it logs, and
//! what it changed.
//!
//! [`supervisor::RunSupervisor`] owns every run's lifecycle; the drivers
//! here run the turn: [`local_agent`] on this computer, [`cloud`] on the
//! session's Cloud machine, [`remote_host`] on a remote host's agent.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{atomic::AtomicUsize, Arc},
};

use crate::{automations::is_no_report, ExecutionStartParams};
use approvals::Approvals;
use config::Config;
use db::{
    models::{AutomationRun, ProjectRecord, SessionLocation, TaskMerge, TaskRecord, TaskRun},
    types::RunStatus,
    DBService,
};
use events::EventService;
use executors::{CodingAgent, ExecutionEnv, ExecutorConfigs, StandardCodingAgentExecutor};
use futures::{
    stream::{self, BoxStream},
    StreamExt,
};
use git::{DiffTarget, GitService};
use log_types::{Diff, LogEntry};
use server_contract::BaseCodingAgent;
use server_contract::ExecutionLocation;
use tokio::sync::RwLock;
use uuid::Uuid;

use crate::log_writer::{self, ExecutionLogWriter};
use crate::session_tokens::SessionTokens;
use crate::LocalRuntime;

mod cloud;
mod executor_approval_bridge;
mod local_agent;
mod remote_host;
pub(crate) mod run_log;
pub(crate) mod supervisor;
pub use cloud::{CloudResolution, CloudResultChanges, CloudResultChoice};
pub use run_log::RunLog;
pub use supervisor::{RunContext, RunDriver, RunEnd};

use supervisor::RunSupervisor;

#[derive(Debug, thiserror::Error)]
pub enum ContainerError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error(transparent)]
    Git(#[from] git::GitServiceError),
    #[error(transparent)]
    Worktree(#[from] worktree::WorktreeError),
    #[error("task run not found: {0}")]
    TaskRunNotFound(Uuid),
    #[error("execution already running for task run {0}")]
    ExecutionAlreadyRunning(Uuid),
    #[error("bad request: {0}")]
    BadRequest(&'static str),
    #[error(transparent)]
    Join(#[from] tokio::task::JoinError),
    #[error(transparent)]
    Diff(#[from] diff_stream::DiffStreamError),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

#[derive(Clone)]
pub struct LocalContainerService {
    db: DBService,
    git: GitService,
    config: Arc<RwLock<Config>>,
    approvals: Approvals,
    events: EventService,
    logs_dir: PathBuf,
    worktree_watchers: filesystem::WorktreeWatcherService,
    session_tokens: SessionTokens,
    supervisor: RunSupervisor,
    /// Checkouts whose session is running a turn in Cloud. Their state was
    /// sent to the machine and the result comes back into them, so nothing
    /// may write to them meanwhile.
    cloud_held: Arc<std::sync::RwLock<HashSet<PathBuf>>>,
    /// The remote host registry turns on a host read.
    remote_hosts: Arc<std::sync::RwLock<Arc<crate::remote_host::RemoteHosts>>>,
    /// Running remote turns, for their connection state and Reconnect.
    remote_turns: Arc<RwLock<std::collections::HashMap<Uuid, Arc<remote_host::RemoteTurnLink>>>>,
}

enum LocalDiff {
    Worktree {
        workspace: PathBuf,
        base: diff_stream::BaseSource,
    },
    Merged {
        repo: PathBuf,
        commit: String,
    },
}

pub(crate) struct CloudHold {
    held: Arc<std::sync::RwLock<HashSet<PathBuf>>>,
    checkout: PathBuf,
}

impl Drop for CloudHold {
    fn drop(&mut self) {
        self.held
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.checkout);
    }
}

/// The agent a run executes with, as the executors build it. `None` from a
/// run that records no agent chro knows: such a run cannot be continued,
/// and pretending it ran another agent would resume the wrong session.
pub(crate) fn run_profile(
    run: &TaskRun,
) -> Result<server_contract::ExecutorProfileId, ContainerError> {
    let stored = run.executor.as_ref().ok_or_else(|| {
        ContainerError::Other(anyhow::anyhow!(
            "This turn records no agent chro knows, so it cannot run. Start a new session instead."
        ))
    })?;
    Ok(stored.clone())
}

impl LocalContainerService {
    pub(crate) fn new(
        db: DBService,
        git: GitService,
        config: Arc<RwLock<Config>>,
        approvals: Approvals,
        events: EventService,
        logs_dir: PathBuf,
        worktree_watchers: filesystem::WorktreeWatcherService,
    ) -> Self {
        let session_tokens = SessionTokens::new();
        let supervisor = RunSupervisor::new(
            db.clone(),
            events.clone(),
            approvals.clone(),
            logs_dir.clone(),
            session_tokens.clone(),
        );
        Self {
            db,
            git,
            config,
            approvals,
            events,
            logs_dir,
            worktree_watchers,
            session_tokens,
            supervisor,
            cloud_held: Arc::new(std::sync::RwLock::new(HashSet::new())),
            remote_hosts: Arc::new(std::sync::RwLock::new(Arc::new(
                crate::remote_host::RemoteHosts::of_this_profile(),
            ))),
            remote_turns: Arc::new(RwLock::new(std::collections::HashMap::new())),
        }
    }

    pub(crate) fn supervisor(&self) -> &RunSupervisor {
        &self.supervisor
    }

    pub async fn cloud_log_page(
        &self,
        run_id: Uuid,
        cursor: u64,
    ) -> std::io::Result<(Vec<LogEntry>, u64, bool)> {
        log_writer::read_log_page(&self.logs_dir, run_id, cursor).await
    }

    /// Whether any of the runs' logs holds any of `texts` (newest run first).
    pub async fn run_logs_mention(
        &self,
        run_ids: &[Uuid],
        texts: &[&str],
    ) -> std::io::Result<bool> {
        log_writer::logs_mention(&self.logs_dir, run_ids, texts).await
    }

    pub fn cloud_repository_root(&self) -> PathBuf {
        self.logs_dir.join("cloud-repositories")
    }

    pub async fn cloud_run_active(&self, run_id: Uuid) -> bool {
        self.supervisor.is_live(run_id).await
    }

    /// The remote host registry.
    pub fn remote_hosts(&self) -> Arc<crate::remote_host::RemoteHosts> {
        self.remote_hosts
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Replaces where remote hosts and their keys are kept. The app keeps the
    /// profile's registry; a test points it at its own file and store.
    pub fn use_remote_hosts(&self, hosts: crate::remote_host::RemoteHosts) {
        *self.remote_hosts.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(hosts);
    }

    /// Whether `path` lies in a checkout held by a turn running in Cloud.
    pub fn cloud_holds(&self, path: &Path) -> bool {
        self.cloud_held
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|held| path.starts_with(held))
    }

    /// Holds `checkout` until the returned guard is dropped.
    pub(crate) fn hold_for_cloud(&self, checkout: &Path) -> CloudHold {
        let checkout = checkout.to_path_buf();
        self.cloud_held
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(checkout.clone());
        CloudHold {
            held: self.cloud_held.clone(),
            checkout,
        }
    }

    /// Credentials of the turns currently running, for the operator API.
    pub fn session_tokens(&self) -> &SessionTokens {
        &self.session_tokens
    }

    /// Start the run `params` names wherever its session runs.
    pub(crate) async fn start(
        &self,
        runtime: LocalRuntime,
        params: ExecutionStartParams,
    ) -> Result<(), ContainerError> {
        let location = SessionLocation::of_run(self.db.pool(), params.task_run_id)
            .await?
            .unwrap_or_default();
        let driver: Box<dyn RunDriver> = match &location {
            ExecutionLocation::Computer => {
                Box::new(local_agent::LocalAgentDriver::new(self.clone()))
            }
            ExecutionLocation::Cloud => Box::new(cloud::CloudDriver::new(self.clone())),
            ExecutionLocation::RemoteHost(host) => {
                Box::new(remote_host::RemoteHostDriver::new(self.clone(), *host))
            }
        };
        self.supervisor
            .start(runtime, params, location, driver)
            .await
    }

    /// Create a CodingAgent from the run's recorded agent, with the user's
    /// launch settings for that agent (extra arguments, question tool).
    pub(crate) async fn agent_for_run(
        &self,
        run_id: Uuid,
    ) -> Result<(CodingAgent, BaseCodingAgent), ContainerError> {
        let run = TaskRun::find_by_id(self.db.pool(), run_id)
            .await?
            .ok_or(ContainerError::TaskRunNotFound(run_id))?;
        let profile_id = run_profile(&run)?;
        // A variant no longer configured falls back to the same agent's
        // default variant; the agent itself never changes.
        let coding_agent = ExecutorConfigs::get_cached().get_coding_agent_or_default(&profile_id);
        let base_agent = coding_agent.base_agent();
        let (launch_args, question_tool) = {
            let config = self.config.read().await;
            (
                config
                    .agent_launch_args
                    .get(&base_agent)
                    .cloned()
                    .unwrap_or_default(),
                !config.question_tool_disabled.contains(&base_agent),
            )
        };
        let coding_agent = coding_agent
            .with_launch_args(&launch_args)
            .with_question_tool(question_tool);
        Ok((coding_agent, base_agent))
    }

    fn collect_workspace_repo_names(workspace_path: &Path) -> Vec<String> {
        std::fs::read_dir(workspace_path)
            .ok()
            .into_iter()
            .flat_map(|entries| entries.filter_map(Result::ok))
            .filter_map(|entry| {
                entry
                    .file_type()
                    .ok()
                    .filter(|t| t.is_dir())
                    .map(|_| entry.file_name().to_string_lossy().to_string())
            })
            .collect()
    }

    /// Add entries to a run's log: through its ordered log while it runs,
    /// else straight to its file.
    pub async fn append_logs(
        &self,
        task_run_id: Uuid,
        entries: &[LogEntry],
    ) -> Result<(), ContainerError> {
        if entries.is_empty() {
            return Ok(());
        }
        if let Some(log) = self.supervisor.log_of(task_run_id).await {
            for entry in entries {
                log.record(entry.clone()).await;
            }
            return Ok(());
        }
        let mut writer = ExecutionLogWriter::new(&self.logs_dir, task_run_id).await?;
        writer.append_entries(entries).await?;
        Ok(())
    }

    /// Read log entries from the per-run JSONL file.
    pub async fn fetch_logs(&self, task_run_id: Uuid) -> Result<Vec<LogEntry>, ContainerError> {
        Ok(log_writer::read_log_entries(&self.logs_dir, task_run_id).await?)
    }

    pub async fn append_stdout(
        &self,
        task_run_id: Uuid,
        message: impl AsRef<str>,
    ) -> Result<(), ContainerError> {
        self.append_logs(
            task_run_id,
            &[LogEntry::Stdout(message.as_ref().to_string())],
        )
        .await
    }

    /// Record the workspace HEAD a run starts from.
    ///
    /// The run ledger (`before`/`after_head_commit`) is the only anchor that
    /// survives worktree deletion: fork resolves the source's code state from
    /// it, so it must be a real commit, not a value the frontend may or may not
    /// backfill. Best-effort — a non-git workspace has no HEAD.
    async fn record_run_start_commit(&self, run_id: Uuid, workspace_path: &Path) {
        let git = self.git.clone();
        let workspace = workspace_path.to_path_buf();
        let head = crate::perf::spawn_blocking_instrumented("git.run_start_head", move || {
            git.head_commit(&workspace)
        })
        .await;
        if let Ok(Ok(oid)) = head {
            let sha = oid.as_oid().to_string();
            match sqlx::query(
                "UPDATE task_runs SET before_head_commit = ?, updated_at = datetime('now') WHERE id = ? AND before_head_commit IS NULL",
            )
            .bind(&sha)
            .bind(run_id)
            .execute(self.db.pool())
            .await
            {
                Ok(_) => self.events.run_changed(run_id).await,
                Err(e) => tracing::warn!(%run_id, error = %e, "[record_run_start_commit] failed to persist before_head_commit"),
            }
        }
    }

    /// Auto-commit changes after successful execution.
    /// Commits all changes in the workspace if any exist.
    async fn try_commit_changes(&self, run_id: Uuid, workspace_path: &Path) {
        let message = format!("Auto-commit changes from task run {}", run_id);

        // commit_all runs a blocking git status scan + commit; offload it so it
        // never ties up an async worker thread on large worktrees.
        let git = self.git.clone();
        let workspace = workspace_path.to_path_buf();
        let result = crate::perf::spawn_blocking_instrumented("git.auto_commit", move || {
            git.commit_all(&workspace, &message)
        })
        .await;

        // Whether or not there were changes to commit, the workspace HEAD after
        // this run is where its work landed — that is the fork anchor. Record
        // it (the committed oid, or the unchanged HEAD) so the ledger is real.
        let after: Option<String> = match &result {
            Ok(Ok(Some(oid))) => Some(oid.clone()),
            _ => {
                let git = self.git.clone();
                let workspace = workspace_path.to_path_buf();
                crate::perf::spawn_blocking_instrumented("git.after_head", move || {
                    git.head_commit(&workspace)
                })
                .await
                .ok()
                .and_then(|r| r.ok())
                .map(|oid| oid.as_oid().to_string())
            }
        };
        if let Some(sha) = after {
            match sqlx::query(
                "UPDATE task_runs SET after_head_commit = ?, updated_at = datetime('now') WHERE id = ?",
            )
            .bind(&sha)
            .bind(run_id)
            .execute(self.db.pool())
            .await
            {
                Ok(_) => self.events.run_changed(run_id).await,
                Err(e) => tracing::warn!(%run_id, error = %e, "[try_commit_changes] failed to persist after_head_commit"),
            }
        }

        match result {
            Ok(Ok(Some(oid))) => {
                tracing::info!(%run_id, %oid, "[try_commit_changes] committed changes");
                if let Ok(run) = TaskRun::get(self.db.pool(), run_id).await {
                    self.settle_home_dir(run.task_id, workspace_path, &oid)
                        .await;
                }
            }
            Ok(Ok(None)) => {
                tracing::debug!(%run_id, "[try_commit_changes] no changes to commit");
            }
            Ok(Err(e)) => {
                tracing::warn!(%run_id, error = %e, "[try_commit_changes] failed to commit changes");
            }
            Err(e) => {
                tracing::warn!(%run_id, error = %e, "[try_commit_changes] commit task failed to join");
            }
        }
    }

    async fn settle_home_dir(&self, task_id: Uuid, workspace_path: &Path, commit_sha: &str) {
        let task = match TaskRecord::find_by_id(self.db.pool(), task_id).await {
            Ok(Some(task)) => task,
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(%task_id, error = %e, "[settle_home_dir] failed to load task");
                return;
            }
        };
        if task.home_dir.is_some() {
            return;
        }
        let git = self.git.clone();
        let workspace = workspace_path.to_path_buf();
        let sha = commit_sha.to_string();
        let paths =
            crate::perf::spawn_blocking_instrumented("git.commit_changed_paths", move || {
                git.commit_changed_paths(&workspace, &sha)
            })
            .await;
        let paths = match paths {
            Ok(Ok(paths)) => paths,
            Ok(Err(e)) => {
                tracing::warn!(%task_id, error = %e, "[settle_home_dir] failed to list commit paths");
                return;
            }
            Err(e) => {
                tracing::warn!(%task_id, error = %e, "[settle_home_dir] task failed to join");
                return;
            }
        };
        let Some(home_dir) = git::common_ancestor_dir(&paths) else {
            return;
        };
        if let Err(e) = TaskRecord::set_home_dir(self.db.pool(), task_id, &home_dir).await {
            tracing::warn!(%task_id, error = %e, "[settle_home_dir] failed to persist home_dir");
        } else {
            tracing::info!(%task_id, home_dir, "[settle_home_dir] addressed task");
            self.events.task_changed(task_id).await;
        }
    }

    /// Name the session a run opens: replace the task's prompt-derived title
    /// with one the agent's model writes from the opening request, and give
    /// it the icon the same call picked.
    ///
    /// Detached and best-effort. The call takes seconds and may fail (CLI
    /// signed out, offline, timed out); none of that may hold the run back,
    /// and the task then simply keeps the title it has. A title a person
    /// chose in the meantime is pinned and wins; so does an icon.
    fn spawn_session_titling(
        &self,
        run_id: Uuid,
        task_id: Uuid,
        agent: CodingAgent,
        request: String,
        env: ExecutionEnv,
    ) {
        let pool = self.db.pool().clone();
        let events = self.events.clone();
        tokio::spawn(async move {
            let name = match agent.generate_session_name(&request, &env).await {
                Ok(Some(name)) => name,
                Ok(None) => return,
                Err(err) => {
                    tracing::warn!(%run_id, %task_id, error = %err, "[spawn_session_titling] failed to generate session title");
                    return;
                }
            };
            match TaskRecord::adopt_session_name(&pool, task_id, &name.title, name.icon.as_deref())
                .await
            {
                Ok(changed) => {
                    if changed {
                        events.task_changed(task_id).await;
                    }
                    tracing::debug!(%run_id, %task_id, changed, "[spawn_session_titling] generated session title")
                }
                Err(err) => {
                    tracing::warn!(%run_id, %task_id, error = %err, "[spawn_session_titling] failed to store session title")
                }
            }
        });
    }

    /// Record a completed run's outcome summary in the background: reading
    /// the run's logs must never delay the completion path.
    pub(crate) fn spawn_outcome_summary(
        &self,
        run_id: Uuid,
        session_id: Uuid,
    ) -> tokio::task::JoinHandle<()> {
        let this = self.clone();
        tokio::spawn(async move {
            if let Err(err) = this.record_run_outcome(run_id, session_id).await {
                tracing::warn!(%run_id, error = %err, "failed to record run outcome summary");
            }
        })
    }

    /// Derive a one-line outcome from the run's final assistant message and
    /// persist it: per-session on `task_sessions.summary`, and denormalized
    /// onto the task as `last_summary` for list surfaces when the run is the
    /// task's latest. No-op when the run produced no assistant prose (e.g. it
    /// only ran tools) or was a scheduled run with nothing to report.
    async fn record_run_outcome(
        &self,
        run_id: Uuid,
        session_id: Uuid,
    ) -> Result<(), ContainerError> {
        let entries = self.fetch_logs(run_id).await?;
        let run = TaskRun::get(self.db.pool(), run_id).await?;
        let task_id = run.task_id;
        let latest: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM task_runs WHERE task_id = ? ORDER BY created_at DESC, rowid DESC LIMIT 1",
        )
        .bind(task_id)
        .fetch_optional(self.db.pool())
        .await?;
        let reply = tokio::task::spawn_blocking(move || {
            crate::run_replay::final_reply(Some(&run), &entries)
        })
        .await?;
        let Some(reply) = reply else {
            return Ok(());
        };
        let Some(summary) = crate::transcript::outcome_summary(&reply) else {
            return Ok(());
        };
        // NO_REPORT is the agent's answer to the scheduler, not an outcome.
        if is_no_report(&reply)
            && AutomationRun::find_by_task_run(self.db.pool(), run_id)
                .await?
                .is_some()
        {
            return Ok(());
        }

        db::models::TaskSession::set_summary_by_run_id(self.db.pool(), run_id, &summary).await?;
        self.events.session_changed(session_id).await;
        if latest == Some(run_id) {
            TaskRecord::set_last_summary(self.db.pool(), task_id, &summary).await?;
            self.events.task_changed(task_id).await;
        }
        tracing::debug!(%run_id, %task_id, summary_chars = summary.chars().count(), "[record_run_outcome] stored outcome summary");
        Ok(())
    }

    /// The live log stream of a run, or `None` when it is not running: its
    /// approvals as they stand, then its log and approval changes as they
    /// happen, ending with the run.
    pub(crate) async fn live_log_stream(
        &self,
        run_id: Uuid,
    ) -> Option<BoxStream<'static, Result<LogEntry, std::io::Error>>> {
        let store = self.supervisor.live_store(run_id).await?;
        let follow = store.follow();
        let approvals = self.approval_patches(run_id).await;
        // The log ends with `Finished`; the approvals the run closed on the
        // way are sent once more after it so the end state is complete.
        let closing = {
            let approvals = self.approvals.clone();
            stream::once(async move {
                approvals
                    .list_for_run(run_id)
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .map(|record| record.patch())
                    .collect::<Vec<_>>()
            })
            .flat_map(stream::iter)
        };
        let log = follow.filter(|entry| {
            futures::future::ready(matches!(entry, LogEntry::JsonPatch(_) | LogEntry::Finished))
        });
        let merged = stream::select(log.map(Some), approvals.map(Some)).boxed();
        let until_finished = stream::unfold((merged, false), |(mut merged, done)| async move {
            if done {
                return None;
            }
            match merged.next().await.flatten() {
                Some(LogEntry::Finished) => Some((None, (merged, true))),
                Some(entry) => Some((Some(entry), (merged, false))),
                None => None,
            }
        })
        .filter_map(futures::future::ready);
        Some(
            until_finished
                .chain(closing)
                .chain(stream::once(async { LogEntry::Finished }))
                .map(Ok)
                .boxed(),
        )
    }

    /// The run's approvals as patches: the ones it has now, then each change
    /// while the run is live.
    async fn approval_patches(&self, run_id: Uuid) -> BoxStream<'static, LogEntry> {
        // Subscribed before the snapshot read: nothing falls in between.
        let changes = tokio_stream::wrappers::BroadcastStream::new(self.approvals.subscribe());
        let now = self
            .approvals
            .list_for_run(run_id)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|record| record.patch())
            .collect::<Vec<_>>();
        let live = match self.supervisor.ended(run_id).await {
            Some(ended) => changes
                .filter_map(move |change| {
                    futures::future::ready(match change {
                        Ok(record) if record.request.task_run_id == run_id => Some(record.patch()),
                        _ => None,
                    })
                })
                .take_until(ended)
                .boxed(),
            None => stream::empty().boxed(),
        };
        stream::iter(now).chain(live).boxed()
    }

    pub async fn stream_diff(
        &self,
        task_run_id: Uuid,
        stats_only: bool,
    ) -> Result<BoxStream<'static, Result<LogEntry, std::io::Error>>, ContainerError> {
        self.stream_diff_scoped(task_run_id, stats_only, log_types::DiffScope::Branch)
            .await
    }

    pub async fn stream_diff_scoped(
        &self,
        task_run_id: Uuid,
        stats_only: bool,
        scope: log_types::DiffScope,
    ) -> Result<BoxStream<'static, Result<LogEntry, std::io::Error>>, ContainerError> {
        let run = TaskRun::find_by_id(self.db.pool(), task_run_id)
            .await?
            .ok_or(ContainerError::TaskRunNotFound(task_run_id))?;
        match db::models::SessionLocation::get(self.db.pool(), run.task_id).await? {
            Some(ExecutionLocation::Cloud)
                if matches!(run.status, RunStatus::Pending | RunStatus::Running) =>
            {
                return self.cloud_diff_stream(task_run_id, stats_only).await;
            }
            // A remote host's turns change no files here.
            Some(ExecutionLocation::RemoteHost(_)) => {
                return Ok(stream::iter([
                    Ok(diff_stream::snapshot_complete()),
                    Ok(LogEntry::Finished),
                ])
                .boxed());
            }
            _ => {}
        }
        let (workspace_path, base) = match self.local_diff(&run, scope).await? {
            LocalDiff::Merged { repo, commit } => {
                return self
                    .create_merged_diff_stream(&repo, &commit, stats_only)
                    .await;
            }
            LocalDiff::Worktree { workspace, base } => (workspace, base),
        };
        let events = self.worktree_watchers.subscribe(workspace_path.clone());
        let handle =
            diff_stream::create(self.git.clone(), workspace_path, base, stats_only, events);
        let approvals = self.approval_patches(task_run_id).await.map(Ok);
        Ok(stream::select(approvals, handle.boxed()).boxed())
    }

    pub(crate) async fn diff_base_blob(
        &self,
        run: &TaskRun,
        path: PathBuf,
        limit: usize,
    ) -> Result<git::DiffBlob, ContainerError> {
        match SessionLocation::get(self.db.pool(), run.task_id).await? {
            Some(ExecutionLocation::RemoteHost(_)) => return Ok(git::DiffBlob::Missing),
            Some(ExecutionLocation::Cloud)
                if matches!(run.status, RunStatus::Pending | RunStatus::Running) =>
            {
                return Ok(git::DiffBlob::Missing);
            }
            _ => {}
        }
        // The phone subscribes to the default (branch) run diff.
        let diff = self.local_diff(run, log_types::DiffScope::Branch).await?;
        let git = self.git.clone();
        Ok(tokio::task::spawn_blocking(move || {
            let target = match &diff {
                LocalDiff::Merged { repo, commit } => DiffTarget::Commit {
                    repo_path: repo,
                    commit_sha: commit,
                },
                LocalDiff::Worktree { workspace, base } => DiffTarget::Worktree {
                    worktree_path: workspace,
                    base_commit: base.resolve(&git)?,
                },
            };
            git.diff_base_blob(target, &path, limit)
        })
        .await??)
    }

    async fn local_diff(
        &self,
        run: &TaskRun,
        scope: log_types::DiffScope,
    ) -> Result<LocalDiff, ContainerError> {
        let project_repo_path = self.get_project_repo_path(run.task_id).await?;
        let latest_merge = TaskMerge::find_latest_by_task(self.db.pool(), run.task_id).await?;
        let session_base = if scope == log_types::DiffScope::Session {
            let first: Option<Option<String>> = sqlx::query_scalar(
                "SELECT before_head_commit FROM task_runs WHERE task_id = ? ORDER BY created_at ASC, rowid ASC LIMIT 1"
            ).bind(run.task_id).fetch_optional(self.db.pool()).await?;
            let before = first.flatten();
            let git = self.git.clone();
            let workspace = run.workspace_path.clone().map(PathBuf::from);
            tokio::task::spawn_blocking(move || {
                let commit = workspace
                    .as_deref()
                    .zip(before.as_deref())
                    .and_then(|(path, before)| git.ancestor_commit(path, before));
                match diff_stream::resolve_session_base(before.as_deref(), commit.is_some()) {
                    diff_stream::DiffBase::Session(_) => commit,
                    diff_stream::DiffBase::Branch => None,
                }
            })
            .await?
        } else {
            None
        };

        let is_ahead = match (run.branch_name.as_deref(), run.target_branch.as_deref()) {
            (Some(branch), Some(target_branch)) => {
                let git = self.git.clone();
                let repo_path = project_repo_path.clone();
                let branch = branch.to_string();
                let target_branch = target_branch.to_string();
                tokio::task::spawn_blocking(move || {
                    git.get_branch_status(&repo_path, &branch, &target_branch)
                        .map(|(ahead, _)| ahead > 0)
                        .unwrap_or(false)
                })
                .await?
            }
            _ => false,
        };

        let is_clean = self
            .is_container_clean(run.workspace_path.as_deref())
            .await?;

        if let Some(merge) = latest_merge {
            if let Some(commit) = merge.merge_commit() {
                if session_base.is_none() && is_clean && !is_ahead {
                    return Ok(LocalDiff::Merged {
                        repo: project_repo_path,
                        commit: commit.to_owned(),
                    });
                }
            }
        }

        let workspace = run
            .workspace_path
            .clone()
            .ok_or(ContainerError::BadRequest("workspace path missing"))?;
        let workspace_path = PathBuf::from(workspace);
        if !workspace_path.exists() {
            return Err(ContainerError::BadRequest("workspace path missing"));
        }
        // A branch/target run anchors its diff on the live merge-base, resolved
        // on every recompute so a rebase re-anchors the diff instead of leaking
        // the target branch's commits. Runs without a branch (e.g. non-git) fall
        // back to a fixed worktree HEAD captured now.
        let branch_base = match (run.branch_name.as_deref(), run.target_branch.as_deref()) {
            (Some(branch), Some(target_branch)) => diff_stream::BaseSource::MergeBase {
                repo_path: project_repo_path.clone(),
                branch: branch.to_string(),
                target: target_branch.to_string(),
            },
            _ => {
                let git = self.git.clone();
                let wp = workspace_path.clone();
                let head = tokio::task::spawn_blocking(move || git.head_commit(&wp)).await??;
                diff_stream::BaseSource::Fixed(head)
            }
        };
        let base = if let Some(commit) = session_base {
            diff_stream::BaseSource::Session {
                worktree: workspace_path.clone(),
                before: commit.as_oid().to_string(),
                branch: Box::new(branch_base),
            }
        } else {
            branch_base
        };
        Ok(LocalDiff::Worktree {
            workspace: workspace_path,
            base,
        })
    }

    async fn get_project_repo_path(&self, task_id: Uuid) -> Result<PathBuf, ContainerError> {
        let task = TaskRecord::get(self.db.pool(), task_id).await?;
        let project = ProjectRecord::get(self.db.pool(), task.project_id).await?;
        Ok(PathBuf::from(project.git_repo_path))
    }

    async fn is_container_clean(
        &self,
        workspace_path: Option<&str>,
    ) -> Result<bool, ContainerError> {
        if let Some(path) = workspace_path {
            let path = PathBuf::from(path);
            if path.exists() {
                let git = self.git.clone();
                return Ok(
                    tokio::task::spawn_blocking(move || git.is_worktree_clean(&path)).await??,
                );
            }
        }
        Ok(true)
    }

    async fn create_merged_diff_stream(
        &self,
        project_repo_path: &Path,
        merge_commit_id: &str,
        stats_only: bool,
    ) -> Result<BoxStream<'static, Result<LogEntry, std::io::Error>>, ContainerError> {
        // get_diffs walks the commit tree via git2; offload so building a merged
        // diff stream never blocks an async worker thread.
        let git = self.git.clone();
        let repo_path = project_repo_path.to_path_buf();
        let commit_sha = merge_commit_id.to_string();
        let diffs = tokio::task::spawn_blocking(move || {
            git.get_diffs(
                DiffTarget::Commit {
                    repo_path: &repo_path,
                    commit_sha: &commit_sha,
                },
                None,
            )
        })
        .await??;

        let cumulative = Arc::new(AtomicUsize::new(0));
        let mut entries = diffs
            .into_iter()
            .map(|mut diff| {
                diff_stream::apply_stream_omit_policy(&mut diff, &cumulative, stats_only);
                diff_to_entry(diff)
            })
            .collect::<Vec<_>>();
        // Same snapshot contract as the live worktree stream: a first message
        // is sent even when the merged diff is empty.
        entries.push(diff_stream::snapshot_complete());

        let stream = stream::iter(entries.into_iter().map(Ok::<_, std::io::Error>))
            .chain(stream::once(async {
                Ok::<_, std::io::Error>(LogEntry::Finished)
            }))
            .boxed();

        Ok(stream)
    }
}

fn diff_to_entry(diff: Diff) -> LogEntry {
    let key = diff
        .path_key()
        .map(|value| value.to_string())
        .unwrap_or_else(|| "unknown".into());
    let patch = serde_json::json!([{
        "op": "add",
        "path": format!("/diffs/{}", escape_json_pointer_segment(&key)),
        "value": { "type": "DIFF", "content": diff }
    }]);
    LogEntry::JsonPatch(patch)
}

fn escape_json_pointer_segment(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod tests {
    use chrono::{SubsecRound, Utc};
    use db::{
        models::{AgentProfile, AutomationOutcome, AutomationTrigger, TaskSession},
        types::{RunPhase, TaskStatus},
    };
    use executors::RunOutcome;

    use super::{supervisor::RunInput, *};

    /// A container over a throwaway database.
    async fn build_service() -> (LocalContainerService, tempfile::TempDir) {
        let temp = tempfile::tempdir().unwrap();
        let db = DBService::new_with_path(temp.path().join("test.db"))
            .await
            .unwrap();
        let service = LocalContainerService::new(
            db.clone(),
            GitService::new(),
            Arc::new(RwLock::new(Config::default())),
            Approvals::new(db.clone()),
            EventService::new(db),
            temp.path().join("logs"),
            filesystem::WorktreeWatcherService::default(),
        );
        (service, temp)
    }

    /// A task with one run in `run_status` whose session is the task's
    /// active one. Returns `(task_id, run_id)`.
    async fn seed_running_task(
        service: &LocalContainerService,
        run_status: RunStatus,
    ) -> (Uuid, Uuid) {
        let pool = service.db.pool();
        let project = ProjectRecord::ensure_with_name_hint(pool, "/tmp/container-test", None)
            .await
            .unwrap()
            .project;
        let task = TaskRecord::new(project.id, "running task", None);
        task.insert(pool).await.unwrap();
        let run_id = seed_run(service, task.id, run_status).await;
        TaskRecord::update_status(pool, task.id, TaskStatus::InProgress)
            .await
            .unwrap();
        (task.id, run_id)
    }

    #[tokio::test]
    async fn delegation_launch_acknowledges_the_entire_packet_exactly_once() {
        use db::models::{HandoffInfo, TaskContextRef, TaskContextRefInput};

        let (service, _temp) = build_service().await;
        let pool = service.db.pool();
        let (parent, run) = seed_running_task(&service, RunStatus::Pending).await;
        let (child, past) = seed_running_task(&service, RunStatus::Completed).await;
        let info = HandoffInfo {
            run_id: past,
            commit: None,
            branch: None,
            delivered: false,
        };
        let edge = TaskContextRef::insert_for_task(
            pool,
            parent,
            None,
            None,
            &TaskContextRefInput::handoff(child, info, None),
            0,
        )
        .await
        .unwrap();
        let supervisor = service.supervisor();
        // A stale second receipt must roll back the first and the launch.
        let stale = RunInput::Launched(vec![edge.id, Uuid::new_v4()]);
        assert!(supervisor.apply(run, &stale, None, None).await.is_err());
        assert_eq!(
            TaskRun::get(pool, run).await.unwrap().status,
            RunStatus::Pending
        );
        let valid = RunInput::Launched(vec![edge.id]);
        assert_eq!(
            supervisor.apply(run, &valid, None, None).await.unwrap(),
            RunPhase::Running
        );
        let retry = seed_run(&service, parent, RunStatus::Pending).await;
        assert!(supervisor.apply(retry, &valid, None, None).await.is_err());
        assert_eq!(
            TaskRun::get(pool, retry).await.unwrap().status,
            RunStatus::Pending
        );
        let reports = TaskContextRef::list_by_task_id(pool, parent).await.unwrap();
        let report: HandoffInfo =
            serde_json::from_str(reports[0].metadata_json.as_deref().unwrap()).unwrap();
        assert!(report.delivered);
    }

    /// A run of `task_id` in `run_status` whose session becomes the task's
    /// active one.
    async fn seed_run(
        service: &LocalContainerService,
        task_id: Uuid,
        run_status: RunStatus,
    ) -> Uuid {
        let pool = service.db.pool();
        let mut run = TaskRun::new_local(task_id, None);
        run.status = run_status;
        run.insert(pool).await.unwrap();
        let agent = AgentProfile::ensure_default_desktop_profile(pool)
            .await
            .unwrap();
        let mut session = TaskSession::new(task_id, agent, Some("prompt".into()));
        session.task_run_id = Some(run.id);
        session.insert(pool).await.unwrap();
        sqlx::query(
            "UPDATE task_records SET active_session_id = ?, awaiting_input = 1 WHERE id = ?",
        )
        .bind(session.id)
        .bind(task_id)
        .execute(pool)
        .await
        .unwrap();
        run.id
    }

    #[tokio::test]
    async fn auto_commit_assigns_the_first_usable_directory_and_preserves_explicit_root() {
        let (service, temp) = build_service().await;
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        assert!(process::std_command("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
        let (task_id, run_id) = seed_running_task(&service, RunStatus::Completed).await;
        let home_dir = |service: LocalContainerService| async move {
            TaskRecord::get(service.db.pool(), task_id)
                .await
                .unwrap()
                .home_dir
        };
        std::fs::create_dir_all(repo.join("src/deep")).unwrap();
        std::fs::write(repo.join("src/deep/file.rs"), "first").unwrap();
        service.try_commit_changes(run_id, &repo).await;
        assert_eq!(home_dir(service.clone()).await.as_deref(), Some("src/deep"));
        std::fs::write(repo.join("README.md"), "later").unwrap();
        service.try_commit_changes(run_id, &repo).await;
        assert_eq!(home_dir(service.clone()).await.as_deref(), Some("src/deep"));
        sqlx::query("UPDATE task_records SET home_dir = '' WHERE id = ?")
            .bind(task_id)
            .execute(service.db.pool())
            .await
            .unwrap();
        std::fs::write(repo.join("src/deep/file.rs"), "next").unwrap();
        service.try_commit_changes(run_id, &repo).await;
        assert_eq!(home_dir(service.clone()).await.as_deref(), Some(""));
    }

    /// A row in a session list shows what the session last had to say, and a
    /// scheduled run with nothing to report says nothing.
    #[tokio::test]
    async fn a_scheduled_run_with_nothing_to_report_leaves_the_last_summary() {
        let (service, _temp) = build_service().await;
        let pool = service.db.pool();
        let (task_id, _) = seed_running_task(&service, RunStatus::Completed).await;
        let project_id = TaskRecord::get(pool, task_id).await.unwrap().project_id;
        sqlx::query(
            "INSERT INTO automations (id, project_id, name, prompt, rrule, dtstart, timezone)
             VALUES (?, ?, 'deps', 'check', 'FREQ=DAILY', datetime('now'), 'UTC')",
        )
        .bind(Uuid::nil())
        .bind(project_id)
        .execute(pool)
        .await
        .unwrap();
        let summary_after = |run_id: Uuid, reply: &'static str| {
            let service = service.clone();
            async move {
                let line = serde_json::json!({
                    "type": "assistant",
                    "message": {"role": "assistant", "content": [{"type": "text", "text": reply}]},
                });
                service
                    .append_logs(run_id, &[LogEntry::Stdout(format!("{line}\n"))])
                    .await
                    .unwrap();
                let session_id: Uuid =
                    sqlx::query_scalar("SELECT id FROM task_sessions WHERE task_run_id = ?")
                        .bind(run_id)
                        .fetch_one(service.db.pool())
                        .await
                        .unwrap();
                service
                    .record_run_outcome(run_id, session_id)
                    .await
                    .unwrap();
                TaskRecord::get(service.db.pool(), task_id)
                    .await
                    .unwrap()
                    .last_summary
            }
        };

        let scheduled = seed_run(&service, task_id, RunStatus::Completed).await;
        let mut occurrence = AutomationRun::new(
            Uuid::nil(),
            Utc::now(),
            AutomationTrigger::Schedule,
            AutomationOutcome::Running,
        );
        occurrence.task_run_id = Some(scheduled);
        occurrence.insert(pool).await.unwrap();
        assert_eq!(
            summary_after(scheduled, "tokio moved").await.as_deref(),
            Some("tokio moved")
        );
        assert_eq!(
            summary_after(scheduled, "NO_REPORT").await.as_deref(),
            Some("tokio moved"),
            "nothing to report keeps the last summary"
        );
        // Elsewhere the words are the agent's own.
        let person = seed_run(&service, task_id, RunStatus::Completed).await;
        assert_eq!(
            summary_after(person, "NO_REPORT").await.as_deref(),
            Some("NO_REPORT")
        );
    }

    /// The end of an older overlapping run must not clear the session
    /// pointer that drives the newer run's spinner and Stop button.
    #[tokio::test]
    async fn an_older_runs_end_keeps_the_newer_runs_session() {
        let (service, _temp) = build_service().await;
        let (task_id, older) = seed_running_task(&service, RunStatus::Running).await;
        let _newer = seed_run(&service, task_id, RunStatus::Running).await;
        let active = TaskRecord::get(service.db.pool(), task_id)
            .await
            .unwrap()
            .active_session_id;

        let phase = service
            .supervisor
            .apply(
                older,
                &RunInput::Ended(RunOutcome::Succeeded),
                None,
                Some(0),
            )
            .await
            .unwrap();

        assert_eq!(phase, RunPhase::Completed);
        let task = TaskRecord::get(service.db.pool(), task_id).await.unwrap();
        assert_eq!(task.status, TaskStatus::InProgress);
        assert_eq!(task.active_session_id, active);
        assert!(task.awaiting_input);
    }

    /// Once a run is terminal, a late end cannot rewrite its outcome.
    #[tokio::test]
    async fn a_terminal_run_keeps_its_outcome() {
        let (service, _temp) = build_service().await;
        let (_task_id, run_id) = seed_running_task(&service, RunStatus::Failed).await;

        let phase = service
            .supervisor
            .apply(
                run_id,
                &RunInput::Ended(RunOutcome::Succeeded),
                None,
                Some(0),
            )
            .await
            .unwrap();

        assert_eq!(phase, RunPhase::Failed);
        let run = TaskRun::get(service.db.pool(), run_id).await.unwrap();
        assert_eq!(run.status, RunStatus::Failed);
        assert_eq!(run.exit_code, None);
    }

    /// The UI settles a just-sent turn once the task row shows no active
    /// session AND was updated after the send. A turn that ends in the same
    /// second it was sent would fail that comparison forever if the clear
    /// truncated `updated_at` to whole seconds.
    #[tokio::test]
    async fn a_runs_end_stamps_its_task_with_subsecond_time() {
        let (service, _temp) = build_service().await;
        let (task_id, run_id) = seed_running_task(&service, RunStatus::Running).await;
        let sent_at = Utc::now().trunc_subsecs(3);

        service
            .supervisor
            .apply(
                run_id,
                &RunInput::Ended(RunOutcome::Succeeded),
                None,
                Some(0),
            )
            .await
            .unwrap();

        let task = TaskRecord::get(service.db.pool(), task_id).await.unwrap();
        assert_eq!(task.active_session_id, None);
        assert!(
            task.updated_at.timestamp_millis() >= sent_at.timestamp_millis(),
            "updated_at {} precedes the send at {sent_at}",
            task.updated_at
        );
    }

    /// A session archived while its turn ran stays archived.
    #[tokio::test]
    async fn a_session_archived_during_its_turn_stays_archived() {
        let (service, _temp) = build_service().await;
        let (task_id, run_id) = seed_running_task(&service, RunStatus::Running).await;
        TaskRecord::archive(service.db.pool(), task_id, db::types::ArchiveReason::Manual)
            .await
            .unwrap();

        service
            .supervisor
            .apply(run_id, &RunInput::Ended(RunOutcome::Cancelled), None, None)
            .await
            .unwrap();

        let task = TaskRecord::get(service.db.pool(), task_id).await.unwrap();
        assert_eq!(task.status, TaskStatus::Cancelled);
        assert!(task.archived_at.is_some());
        assert_eq!(task.active_session_id, None);
    }

    /// An open session tab subscribes to a run's log stream as soon as its
    /// pending row is registered, before the driver launches. Live approvals
    /// created later during the turn must still reach that stream.
    #[tokio::test]
    async fn live_log_stream_opened_at_registration_receives_later_approvals() {
        let (service, _temp) = build_service().await;
        let pool = service.db.pool();
        let project = ProjectRecord::ensure_with_name_hint(pool, "/tmp/container-test", None)
            .await
            .unwrap()
            .project;
        let task = TaskRecord::new(project.id, "open session", None);
        task.insert(pool).await.unwrap();

        let run = TaskRun::new_local(task.id, None);
        service.supervisor.register(&run).await.unwrap();

        let mut stream = service
            .live_log_stream(run.id)
            .await
            .expect("registered run exposes its live log stream");

        let (request, _waiter) = service
            .approvals
            .create_with_waiter(approvals::CreateApprovalRequest {
                task_run_id: run.id,
                tool_name: "AskUserQuestion".into(),
                tool_input: serde_json::json!({
                    "questions": [{
                        "question": "Proceed?",
                        "header": "Curino Revoke",
                        "options": [
                            { "label": "Yes", "description": "" },
                            { "label": "No", "description": "" }
                        ],
                        "multiSelect": false
                    }]
                }),
            })
            .await
            .unwrap();

        let entry = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
            .await
            .expect("live approval patch arrives without waiting for run completion")
            .expect("stream stays open")
            .expect("no stream error");
        let LogEntry::JsonPatch(patch) = entry else {
            panic!("expected approval json patch, got {entry:?}");
        };
        assert_eq!(
            patch.pointer("/0/path").and_then(serde_json::Value::as_str),
            Some(format!("/approvals/{}", request.id).as_str())
        );
        assert_eq!(
            patch
                .pointer("/0/value/status/status")
                .and_then(serde_json::Value::as_str),
            Some("pending")
        );

        service.supervisor.release(run.id).await;
    }
}
