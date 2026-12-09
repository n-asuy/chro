use std::{
    collections::{HashMap, HashSet},
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    sync::{atomic::AtomicUsize, Arc},
};

use anyhow::{anyhow, Context};
use approvals::Approvals;
use async_trait::async_trait;
use config::Config;
use db::{
    models::{AutomationRun, ProjectRecord, TaskMerge, TaskRecord, TaskRun},
    types::{RunStatus, TaskStatus},
    DBService,
};
use events::MsgStore;
use executors::{
    BaseCodingAgent, CodingAgent, ExecutionEnv, ExecutionProcess, ExecutorApprovalService,
    ExecutorConfigs, ExecutorExitResult, ExecutorProfileId, RepoContext,
    StandardCodingAgentExecutor,
};
use futures::{
    stream::{self, BoxStream},
    FutureExt, StreamExt,
};
use git::{DiffTarget, GitService};
use log_types::{Diff, LogEntry};
use runtime::{
    automations::is_no_report,
    container::{ContainerError, ContainerService},
    ExecutionEvent, ExecutionEventStream, ExecutionStartParams,
};
use serde_json::Value;
use server_contract::ExecutionLocation;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    sync::{broadcast, oneshot, watch, RwLock},
    task::JoinHandle,
};
use tokio_stream::wrappers::BroadcastStream;
use tracing::{error, warn};
use uuid::Uuid;

use crate::log_writer::{self, ExecutionLogWriter};
use crate::session_tokens::SessionTokens;
use crate::MsgStoreMap;

mod cloud;
mod executor_approval_bridge;
mod remote_host;
pub use cloud::{CloudResolution, CloudResultChanges, CloudResultChoice};

use executor_approval_bridge::ExecutorApprovalBridge;

/// Broker callback fired after a run reaches its terminal state and its
/// auto-commit has settled. Used to close the delegation loop (handoff edge +
/// wake); injected from the runtime because the container cannot depend on it.
pub type RunFinishedHook = Arc<dyn Fn(Uuid) + Send + Sync>;

/// Broker callback fired when a run suspends on an approval (arguments:
/// `run_id`, `approval_id`, `tool_name`). Used for the delegation loop's
/// early-wake half — a gated delegated child would otherwise never complete,
/// so the barrier would never fire. Injected from the runtime, same as
/// [`RunFinishedHook`].
pub type RunApprovalPendingHook = Arc<dyn Fn(Uuid, String, String) + Send + Sync>;

#[derive(Clone)]
pub struct LocalContainerService {
    db: DBService,
    git: GitService,
    msg_stores: MsgStoreMap,
    child_store: Arc<RwLock<HashMap<Uuid, Arc<RwLock<ExecutionProcess>>>>>,
    executions: Arc<RwLock<HashMap<Uuid, ExecutionHandle>>>,
    event_channels: Arc<RwLock<HashMap<Uuid, broadcast::Sender<ExecutionEvent>>>>,
    config: Arc<RwLock<Config>>,
    approvals: Approvals<MsgStore>,
    logs_dir: PathBuf,
    worktree_watchers: filesystem::WorktreeWatcherService,
    run_finished_hook: Arc<RwLock<Option<RunFinishedHook>>>,
    approval_pending_hook: Arc<RwLock<Option<RunApprovalPendingHook>>>,
    session_tokens: SessionTokens,
    /// Checkouts whose session is running a turn in Cloud. Their state was
    /// sent to the machine and the result comes back into them, so nothing
    /// may write to them meanwhile.
    cloud_held: Arc<std::sync::RwLock<HashSet<PathBuf>>>,
    /// The remote host registry turns on a host read.
    remote_hosts: Arc<std::sync::RwLock<Arc<crate::remote_host::RemoteHosts>>>,
    /// Running remote turns, for their connection state and Reconnect.
    remote_turns: Arc<RwLock<HashMap<Uuid, Arc<remote_host::RemoteTurnLink>>>>,
    /// Runs held open with no execution (see [`Self::hold_run`]).
    held_runs: Arc<RwLock<HashSet<Uuid>>>,
}

struct ExecutionHandle {
    cancel: oneshot::Sender<()>,
    join: JoinHandle<()>,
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

fn task_status_for_terminal_run_status(run_status: RunStatus) -> Option<TaskStatus> {
    match run_status {
        RunStatus::Completed | RunStatus::Cancelled => Some(TaskStatus::Completed),
        RunStatus::Failed => Some(TaskStatus::Failed),
        _ => None,
    }
}

impl LocalContainerService {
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
        self.executions.read().await.contains_key(&run_id)
    }

    pub fn new(
        db: DBService,
        git: GitService,
        msg_stores: MsgStoreMap,
        config: Arc<RwLock<Config>>,
        approvals: Approvals<MsgStore>,
        logs_dir: PathBuf,
        worktree_watchers: filesystem::WorktreeWatcherService,
    ) -> Self {
        Self {
            db,
            git,
            msg_stores,
            child_store: Arc::new(RwLock::new(HashMap::new())),
            executions: Arc::new(RwLock::new(HashMap::new())),
            event_channels: Arc::new(RwLock::new(HashMap::new())),
            config,
            approvals,
            logs_dir,
            worktree_watchers,
            run_finished_hook: Arc::new(RwLock::new(None)),
            approval_pending_hook: Arc::new(RwLock::new(None)),
            session_tokens: SessionTokens::new(),
            cloud_held: Arc::new(std::sync::RwLock::new(HashSet::new())),
            remote_hosts: Arc::new(std::sync::RwLock::new(Arc::new(
                crate::remote_host::RemoteHosts::of_this_profile(),
            ))),
            remote_turns: Arc::new(RwLock::new(HashMap::new())),
            held_runs: Arc::new(RwLock::new(HashSet::new())),
        }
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

    /// Keep `run_id` open with no agent behind it: it gets a live log store
    /// that starts with `history` (the run's conversation so far, as an
    /// agent's normalizer would have pushed it), so clients following the
    /// run see that conversation and every approval created for it, and the
    /// orphan sweep treats it as running. Holding a run twice keeps the
    /// first store. Nothing ever finishes it; only a parity fixture's server
    /// holds runs.
    pub async fn hold_run(&self, run_id: Uuid, history: Vec<LogEntry>) {
        self.msg_stores
            .write()
            .await
            .entry(run_id)
            .or_insert_with(|| {
                let store = Arc::new(MsgStore::new());
                for entry in history {
                    // The run has not finished; its clients must keep following.
                    if !matches!(entry, LogEntry::Finished) {
                        store.push(entry);
                    }
                }
                store
            });
        self.held_runs.write().await.insert(run_id);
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

    /// Install the broker's post-completion callback. Set once at bootstrap;
    /// runs that finish before it is installed simply skip it.
    pub async fn set_run_finished_hook(&self, hook: RunFinishedHook) {
        *self.run_finished_hook.write().await = Some(hook);
    }

    /// Install the broker's approval-pending callback. Set once at bootstrap;
    /// approvals raised before it is installed simply skip the early wake.
    pub async fn set_approval_pending_hook(&self, hook: RunApprovalPendingHook) {
        *self.approval_pending_hook.write().await = Some(hook);
    }

    async fn current_profile(&self) -> ExecutorProfileId {
        self.config.read().await.executor_profile.clone()
    }

    async fn resolve_executor_profile_for_run(
        &self,
        run_id: Uuid,
    ) -> Result<ExecutorProfileId, ContainerError> {
        let run = TaskRun::find_by_id(self.db.pool(), run_id)
            .await?
            .ok_or(ContainerError::TaskRunNotFound(run_id))?;
        if let Some(label) = run.executor_label.as_deref() {
            if let Ok(profile) = serde_json::from_str::<ExecutorProfileId>(label) {
                return Ok(profile);
            }
            warn!(%run_id, executor_label = %label, "[resolve_executor_profile_for_run] invalid executor label");
        }

        let fallback = self.current_profile().await;
        warn!(%run_id, fallback = %fallback, "[resolve_executor_profile_for_run] using default executor profile");
        Ok(fallback)
    }

    /// Create a CodingAgent from the task run's executor profile, with the
    /// user's launch settings for that agent (extra arguments, question tool).
    async fn create_agent_for_run(
        &self,
        run_id: Uuid,
    ) -> Result<(CodingAgent, BaseCodingAgent), ContainerError> {
        let profile_id = self.resolve_executor_profile_for_run(run_id).await?;
        let configs = ExecutorConfigs::get_cached();
        let coding_agent = configs.get_coding_agent_or_default(&profile_id);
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
        tracing::debug!(
            profile_id = %profile_id,
            resolved_agent = ?base_agent,
            "[create_agent_for_run] resolved executor profile"
        );
        Ok((coding_agent, base_agent))
    }

    fn collect_workspace_repo_names(workspace_path: &PathBuf) -> Vec<String> {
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

    /// Persist log entries to JSONL file. Does NOT push to MsgStore.
    /// If an active MsgStore exists for this run, entries are pushed there
    /// instead (the background persistence task will write them to file).
    pub async fn append_logs(
        &self,
        task_run_id: Uuid,
        entries: &[LogEntry],
    ) -> Result<(), ContainerError> {
        if entries.is_empty() {
            return Ok(());
        }

        // If run is active, push to MsgStore (background task persists to file).
        let store = {
            let map = self.msg_stores.read().await;
            map.get(&task_run_id).cloned()
        };
        if let Some(store) = store {
            for entry in entries {
                store.push(entry.clone());
            }
            return Ok(());
        }

        // No active execution; write directly to file.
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
        let head = runtime::perf::spawn_blocking_instrumented("git.run_start_head", move || {
            git.head_commit(&workspace)
        })
        .await;
        if let Ok(Ok(oid)) = head {
            let sha = oid.as_oid().to_string();
            if let Err(e) = sqlx::query(
                "UPDATE task_runs SET before_head_commit = ?, updated_at = datetime('now') WHERE id = ? AND before_head_commit IS NULL",
            )
            .bind(&sha)
            .bind(run_id)
            .execute(self.db.pool())
            .await
            {
                tracing::warn!(%run_id, error = %e, "[record_run_start_commit] failed to persist before_head_commit");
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
        let result = runtime::perf::spawn_blocking_instrumented("git.auto_commit", move || {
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
                runtime::perf::spawn_blocking_instrumented("git.after_head", move || {
                    git.head_commit(&workspace)
                })
                .await
                .ok()
                .and_then(|r| r.ok())
                .map(|oid| oid.as_oid().to_string())
            }
        };
        if let Some(sha) = after {
            if let Err(e) = sqlx::query(
                "UPDATE task_runs SET after_head_commit = ?, updated_at = datetime('now') WHERE id = ?",
            )
            .bind(&sha)
            .bind(run_id)
            .execute(self.db.pool())
            .await
            {
                tracing::warn!(%run_id, error = %e, "[try_commit_changes] failed to persist after_head_commit");
            }
        }

        match result {
            Ok(Ok(Some(oid))) => {
                tracing::info!(
                    %run_id,
                    %oid,
                    "[try_commit_changes] committed changes"
                );
                if let Ok(run) = TaskRun::get(self.db.pool(), run_id).await {
                    self.settle_home_dir(run.task_id, workspace_path, &oid)
                        .await;
                }
            }
            Ok(Ok(None)) => {
                tracing::debug!(
                    %run_id,
                    "[try_commit_changes] no changes to commit"
                );
            }
            Ok(Err(e)) => {
                tracing::warn!(
                    %run_id,
                    error = %e,
                    "[try_commit_changes] failed to commit changes"
                );
            }
            Err(e) => {
                tracing::warn!(
                    %run_id,
                    error = %e,
                    "[try_commit_changes] commit task failed to join"
                );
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
            runtime::perf::spawn_blocking_instrumented("git.commit_changed_paths", move || {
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
        }
    }

    async fn finalize_run<F, Fut>(
        &self,
        run_id: Uuid,
        exit_code: Option<i32>,
        housekeeping: F,
    ) -> Result<RunStatus, ContainerError>
    where
        F: FnOnce(RunStatus) -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        let status = self.mark_run_completion(run_id, exit_code).await?;
        housekeeping(status).await;
        Ok(status)
    }

    async fn mark_run_completion(
        &self,
        run_id: Uuid,
        exit_code: Option<i32>,
    ) -> Result<RunStatus, ContainerError> {
        tracing::debug!(
            %run_id,
            ?exit_code,
            "[mark_run_completion] start"
        );

        let status = exit_code
            .map(|code| {
                if code == 0 {
                    RunStatus::Completed
                } else {
                    RunStatus::Failed
                }
            })
            .unwrap_or(RunStatus::Cancelled);

        tracing::debug!(
            %run_id,
            ?status,
            "[mark_run_completion] determined run status"
        );

        let result = sqlx::query(
            "UPDATE task_runs
             SET status = ?, exit_code = ?, completed_at = datetime('now'), updated_at = datetime('now')
             WHERE id = ? AND status IN (?, ?)",
        )
        .bind(status)
        .bind(exit_code)
        .bind(run_id)
        .bind(RunStatus::Pending)
        .bind(RunStatus::Running)
        .execute(self.db.pool())
        .await?;

        // A cancellation or orphan sweep may already have made this run
        // terminal. Never rewrite that outcome when the executor eventually
        // exits; use the persisted status to settle task state instead.
        let effective_status = if result.rows_affected() == 0 {
            TaskRun::find_by_id(self.db.pool(), run_id)
                .await?
                .map(|run| run.status)
                .unwrap_or(status)
        } else {
            status
        };

        tracing::debug!(
            %run_id,
            rows_affected = result.rows_affected(),
            ?effective_status,
            "[mark_run_completion] updated task_runs"
        );

        self.complete_task_execution(run_id, effective_status)
            .await?;

        tracing::info!(
            %run_id,
            ?exit_code,
            ?effective_status,
            "[mark_run_completion] completed"
        );

        Ok(effective_status)
    }

    /// Complete task execution by updating task status and clearing active_session_id.
    async fn complete_task_execution(
        &self,
        run_id: Uuid,
        run_status: RunStatus,
    ) -> Result<(), ContainerError> {
        tracing::debug!(
            %run_id,
            ?run_status,
            "[complete_task_execution] start"
        );

        let Some(task_status) = task_status_for_terminal_run_status(run_status) else {
            tracing::debug!(
                %run_id,
                ?run_status,
                "[complete_task_execution] skipping - run status not terminal"
            );
            return Ok(());
        };

        let run = match TaskRun::find_by_id(self.db.pool(), run_id).await? {
            Some(run) => run,
            None => {
                tracing::warn!(
                    %run_id,
                    "[complete_task_execution] task_run not found in DB"
                );
                return Ok(());
            }
        };

        tracing::debug!(
            %run_id,
            task_id = %run.task_id,
            ?task_status,
            "[complete_task_execution] updating task_records"
        );

        let result = sqlx::query(
            "UPDATE task_records
             SET status = ?, active_session_id = NULL, awaiting_input = 0, updated_at = datetime('now', 'subsec')
             WHERE id = ?
               AND (
                   active_session_id IN (
                       SELECT id FROM task_sessions WHERE task_run_id = ?
                   )
                   OR (
                       active_session_id IS NULL
                       AND NOT EXISTS (
                           SELECT 1 FROM task_runs
                           WHERE task_id = ? AND id != ? AND status IN (?, ?)
                       )
                   )
               )",
        )
        .bind(task_status)
        .bind(run.task_id)
        .bind(run_id)
        .bind(run.task_id)
        .bind(run_id)
        .bind(RunStatus::Pending)
        .bind(RunStatus::Running)
        .execute(self.db.pool())
        .await?;

        let owns_task_state = result.rows_affected() > 0;

        tracing::info!(
            task_id = %run.task_id,
            %run_id,
            ?task_status,
            rows_affected = result.rows_affected(),
            owns_task_state,
            "[complete_task_execution] conditionally settled task_records"
        );

        // Best-effort outcome summary, in the background: reading the run's
        // logs must never delay the completion path (the sidebar spinner
        // resolves off the task_records update above).
        if run_status == RunStatus::Completed {
            let this = self.clone();
            let task_id = run.task_id;
            tokio::spawn(async move {
                if let Err(err) = this
                    .record_run_outcome(run_id, task_id, owns_task_state)
                    .await
                {
                    tracing::warn!(
                        %run_id,
                        error = %err,
                        "[complete_task_execution] failed to record run outcome summary"
                    );
                }
            });
        }

        Ok(())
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
        tokio::spawn(async move {
            let name = match agent.generate_session_name(&request, &env).await {
                Ok(Some(name)) => name,
                Ok(None) => return,
                Err(err) => {
                    tracing::warn!(
                        %run_id,
                        %task_id,
                        error = %err,
                        "[spawn_session_titling] failed to generate session title"
                    );
                    return;
                }
            };
            match TaskRecord::adopt_session_name(&pool, task_id, &name.title, name.icon.as_deref())
                .await
            {
                Ok(changed) => tracing::debug!(
                    %run_id,
                    %task_id,
                    changed,
                    "[spawn_session_titling] generated session title"
                ),
                Err(err) => tracing::warn!(
                    %run_id,
                    %task_id,
                    error = %err,
                    "[spawn_session_titling] failed to store session title"
                ),
            }
        });
    }

    /// Derive a one-line outcome from the run's final assistant message and
    /// persist it: per-session on `task_sessions.summary`, and denormalized
    /// onto the task as `last_summary` for list surfaces. No-op when the run
    /// produced no assistant prose (e.g. it only ran tools) or was a scheduled
    /// run with nothing to report.
    async fn record_run_outcome(
        &self,
        run_id: Uuid,
        task_id: Uuid,
        update_task_summary: bool,
    ) -> Result<(), ContainerError> {
        let entries = self.fetch_logs(run_id).await?;
        let run = TaskRun::find_by_id(self.db.pool(), run_id).await?;
        let reply = tokio::task::spawn_blocking(move || {
            crate::run_replay::final_reply(run.as_ref(), &entries)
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
        if update_task_summary {
            TaskRecord::set_last_summary(self.db.pool(), task_id, &summary).await?;
        }

        tracing::debug!(
            %run_id,
            %task_id,
            summary_chars = summary.chars().count(),
            "[record_run_outcome] stored outcome summary"
        );
        Ok(())
    }

    /// Drop the in-memory bookkeeping for a finished run: the child handle, the
    /// execution handle, the broadcast channel and the log buffer. Removing an
    /// absent key is a no-op, so this is safe to call from any completion path.
    ///
    /// The log buffer holds up to the store's history budget per run, so it
    /// must not outlive the run: later readers replay the persisted JSONL
    /// (flushed before completion is recorded). Streams still attached keep
    /// the buffer alive until they observe `Finished`, which is pushed again
    /// here for the abnormal paths that never pushed one.
    async fn drop_execution_registry(&self, run_id: Uuid) {
        // The turn is over: whatever it left running must not act for it.
        self.session_tokens.revoke_run(run_id);
        self.child_store.write().await.remove(&run_id);
        self.executions.write().await.remove(&run_id);
        self.event_channels.write().await.remove(&run_id);
        if let Some(msg_store) = self.msg_stores.write().await.remove(&run_id) {
            msg_store.push(LogEntry::Finished);
        }
    }

    /// Safety-net finalizer for a run whose execution task ended abnormally: an
    /// error bubbled out of [`Self::run_execution_process`], or the task
    /// panicked, before the normal completion path could clear the session
    /// pointer. Forces a still-running run to a failed terminal state, which
    /// clears `active_session_id`/`awaiting_input` (so the sidebar's running
    /// indicator resolves immediately via the task-records change hook), and
    /// drops the in-memory registry.
    ///
    /// Without this, an abnormal exit left `active_session_id` set until the
    /// next server restart or housekeeping sweep, leaving the session row stuck
    /// "running".
    async fn finalize_failed_execution(&self, run_id: Uuid) {
        // Only force a failed status when the run is still Running; a run that
        // already reached a terminal state (e.g. Cancelled) keeps its real
        // outcome while we still clear any dangling session pointer below.
        match TaskRun::find_by_id(self.db.pool(), run_id).await {
            Ok(Some(run)) if run.status == RunStatus::Running => {
                if let Err(err) = self.mark_run_completion(run_id, Some(1)).await {
                    error!(%run_id, error = %err, "[finalize_failed_execution] mark_run_completion failed");
                }
            }
            Ok(Some(run)) => {
                if let Err(err) = self.complete_task_execution(run_id, run.status).await {
                    error!(%run_id, error = %err, "[finalize_failed_execution] complete_task_execution failed");
                }
            }
            Ok(None) => {
                warn!(%run_id, "[finalize_failed_execution] task_run not found");
            }
            Err(err) => {
                error!(%run_id, error = %err, "[finalize_failed_execution] task_run lookup failed");
            }
        }
        self.drop_execution_registry(run_id).await;
        // A run that died abnormally is still finished: the delegation barrier
        // counts it and the session's queue moves on.
        self.notify_run_finished(run_id).await;
    }

    async fn notify_run_finished(&self, run_id: Uuid) {
        let hook = self.run_finished_hook.read().await.clone();
        if let Some(hook) = hook {
            hook(run_id);
        }
    }

    async fn run_execution_process(
        &self,
        params: ExecutionStartParams,
        events_tx: broadcast::Sender<ExecutionEvent>,
        mut cancel_rx: oneshot::Receiver<()>,
        msg_store: Arc<MsgStore>,
    ) -> Result<(), ContainerError> {
        match db::models::SessionLocation::of_run(self.db.pool(), params.task_run_id).await? {
            Some(ExecutionLocation::Cloud) => {
                return self
                    .run_cloud_execution(params, events_tx, cancel_rx, msg_store)
                    .await;
            }
            Some(ExecutionLocation::RemoteHost(host)) => {
                return self
                    .run_remote_host_execution(params, host, events_tx, cancel_rx, msg_store)
                    .await;
            }
            Some(ExecutionLocation::Computer) | None => {}
        }
        let run_id = params.task_run_id;
        let process_started_at = std::time::Instant::now();
        let is_follow_up = params.resume_session_id.is_some();
        tracing::info!(
            task_run_id = %run_id,
            workspace_path = %params.workspace_path.display(),
            prompt = %params.prompt,
            "[run_execution_process] starting execution"
        );

        // Pin the commit this run starts from before the agent can move HEAD,
        // so the ledger reflects the true base even on a run that ends without
        // committing.
        self.record_run_start_commit(run_id, &params.workspace_path)
            .await;

        let (mut agent, agent_kind) = self.create_agent_for_run(run_id).await?;
        tracing::debug!(
            agent_kind = ?agent_kind,
            "[run_execution_process] using coding agent"
        );
        if let Some(resume) = params.resume_session_id.as_deref() {
            self.bring_conversation_back(run_id, agent_kind, resume, &params.workspace_path)
                .await?;
        }

        let task_id = TaskRun::find_by_id(self.db.pool(), params.task_run_id)
            .await?
            .map(|run| run.task_id);

        let approvals_service: Arc<dyn ExecutorApprovalService> = ExecutorApprovalBridge::new(
            self.approvals.clone(),
            params.task_run_id,
            task_id,
            self.db.clone(),
            self.approval_pending_hook.read().await.clone(),
        );
        agent.use_approvals(approvals_service.clone());

        let repo_names = Self::collect_workspace_repo_names(&params.workspace_path);
        let repo_context = RepoContext::new(params.workspace_path.clone(), repo_names);
        let mut env = ExecutionEnv::new(repo_context, false, String::new());
        // The session's identity and this turn's credential. The `chro` CLI
        // presents the token, and the server resolves `self` and attributes
        // the call from it; the name is only for people and prompts.
        if let Some(task_id) = task_id {
            let session = TaskRecord::find_by_id(self.db.pool(), task_id)
                .await?
                .and_then(|task| task.slug)
                .unwrap_or_else(|| task_id.to_string());
            env.insert(crate::session_processes::SESSION_ENV, session);
            env.insert(
                executors::env::SESSION_TOKEN_ENV,
                self.session_tokens.issue(task_id, run_id),
            );
        }

        // Only a run that opens a session carries a request to name it.
        if let (Some(request), Some(task_id)) = (params.session_title_request.clone(), task_id) {
            self.spawn_session_titling(run_id, task_id, agent.clone(), request, env.clone());
        }

        let spawned = if let Some(session_id) = params.resume_session_id.as_ref() {
            if params.fork_session {
                agent
                    .spawn_fork(&params.workspace_path, &params.prompt, session_id, &env)
                    .await
                    .context("failed to spawn agent fork")?
            } else {
                agent
                    .spawn_follow_up(
                        &params.workspace_path,
                        &params.prompt,
                        session_id,
                        None,
                        &env,
                    )
                    .await
                    .context("failed to spawn agent follow-up")?
            }
        } else {
            agent
                .spawn(&params.workspace_path, &params.prompt, &env)
                .await
                .context("failed to spawn agent")?
        };

        let mut child = spawned.child;
        let exit_signal = spawned.exit_signal;
        let executor_cancel = spawned.cancel;
        let stop_grace = spawned.stop_grace;

        let stdout = child.take_stdout();
        let stderr = child.take_stderr();

        runtime::perf::record_event(
            "execution_spawned",
            serde_json::json!({
                "task_run_id": run_id,
                "agent_kind": format!("{agent_kind:?}"),
                "is_follow_up": is_follow_up,
                "resume_session_id": params.resume_session_id,
            }),
        );

        let child_arc = Arc::new(RwLock::new(child));
        {
            let mut store = self.child_store.write().await;
            store.insert(run_id, child_arc.clone());
        }

        let executor_session_id = params.executor_session_id;

        // Background task: persist MsgStore entries to JSONL file asynchronously.
        // This task also captures external_session_id inline when it appears in
        // the stream, ensuring it is available in the DB before any follow-up.
        let persistence_task = spawn_log_persistence_task(
            self.logs_dir.clone(),
            run_id,
            msg_store.clone(),
            self.db.pool().clone(),
            executor_session_id,
        );

        msg_store.push(LogEntry::UserPrompt(params.prompt.clone()));

        let workspace_path = params.workspace_path.clone();
        agent.normalize_logs(msg_store.clone(), &workspace_path);

        let (completion_tx, mut completion_rx) = watch::channel(false);

        // Shared counters for stdout/stderr diagnostics
        let stdout_lines = Arc::new(AtomicUsize::new(0));
        let stderr_tail: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        const STDERR_TAIL_CAPACITY: usize = 10;
        let saw_result_message = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let result_summary: Arc<std::sync::Mutex<Option<Value>>> =
            Arc::new(std::sync::Mutex::new(None));

        let events_stdout = events_tx.clone();
        let msg_store_stdout = msg_store.clone();
        let stdout_lines_counter = stdout_lines.clone();
        let saw_result_clone = saw_result_message.clone();
        let result_summary_writer = result_summary.clone();
        let stdout_task = tokio::spawn(async move {
            if let Some(stdout) = stdout {
                let mut reader = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    if line.trim().is_empty() {
                        continue;
                    }
                    stdout_lines_counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);

                    msg_store_stdout.push(LogEntry::Stdout(line.clone()));

                    let payload = serde_json::from_str(&line)
                        .unwrap_or(serde_json::Value::String(line.clone()));
                    tracing::debug!(
                        %run_id,
                        "[stdout_task] sending stream event"
                    );
                    let _ = events_stdout.send(ExecutionEvent::Stream {
                        id: run_id,
                        event: payload.clone(),
                    });

                    if result_closes_run(&payload) {
                        tracing::info!(%run_id, "[stdout_task] received result message, signaling completion");
                        saw_result_clone.store(true, std::sync::atomic::Ordering::Relaxed);
                        // Capture key fields from the result for diagnostics
                        if let Ok(mut guard) = result_summary_writer.lock() {
                            let mut summary = serde_json::Map::new();
                            if let Some(v) = payload.get("subtype") {
                                summary.insert("subtype".into(), v.clone());
                            }
                            if let Some(v) = payload.get("is_error") {
                                summary.insert("is_error".into(), v.clone());
                            }
                            if let Some(v) = payload.get("cost_usd") {
                                summary.insert("cost_usd".into(), v.clone());
                            }
                            if let Some(v) = payload.get("duration_ms") {
                                summary.insert("duration_ms".into(), v.clone());
                            }
                            if let Some(v) = payload.get("duration_api_ms") {
                                summary.insert("duration_api_ms".into(), v.clone());
                            }
                            if let Some(v) = payload.get("num_turns") {
                                summary.insert("num_turns".into(), v.clone());
                            }
                            if let Some(v) = payload.get("session_id") {
                                summary.insert("session_id".into(), v.clone());
                            }
                            if let Some(v) = payload.get("stop_reason") {
                                summary.insert("stop_reason".into(), v.clone());
                            }
                            if let Some(v) = payload.get("error") {
                                summary.insert("error".into(), v.clone());
                            }
                            if let Some(v) = payload.get("total_cost_usd") {
                                summary.insert("total_cost_usd".into(), v.clone());
                            }
                            // Capture result text preview (first 200 chars)
                            if let Some(result_text) =
                                payload.get("result").and_then(|v| v.as_str())
                            {
                                let preview: String = result_text.chars().take(200).collect();
                                summary.insert(
                                    "result_preview".into(),
                                    serde_json::Value::String(preview),
                                );
                            }
                            *guard = Some(serde_json::Value::Object(summary));
                        }
                        let _ = completion_tx.send(true);
                    }
                }
            }
        });

        let events_stderr = events_tx.clone();
        let msg_store_stderr = msg_store.clone();
        let stderr_tail_writer = stderr_tail.clone();
        let stderr_task = tokio::spawn(async move {
            if let Some(stderr) = stderr {
                let mut reader = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    if line.trim().is_empty() {
                        continue;
                    }

                    // Keep last N stderr lines for diagnostics
                    if let Ok(mut tail) = stderr_tail_writer.lock() {
                        if tail.len() >= STDERR_TAIL_CAPACITY {
                            tail.remove(0);
                        }
                        tail.push(line.clone());
                    }

                    msg_store_stderr.push(LogEntry::Stderr(line.clone()));

                    let _ = events_stderr.send(ExecutionEvent::Stderr {
                        id: run_id,
                        data: line,
                    });
                }
            }
        });

        use futures::FutureExt;
        let mut exit_signal_future = exit_signal
            .map(|rx| rx.boxed())
            .unwrap_or_else(|| std::future::pending().boxed());

        enum ExitReason {
            Cancelled,
            ExitSignalSuccess,
            ExitSignalFailure,
            CompletionSignaled,
            ProcessExited,
        }

        impl ExitReason {
            fn as_str(&self) -> &'static str {
                match self {
                    ExitReason::Cancelled => "cancelled",
                    ExitReason::ExitSignalSuccess => "exit_signal_success",
                    ExitReason::ExitSignalFailure => "exit_signal_failure",
                    ExitReason::CompletionSignaled => "completion_signaled",
                    ExitReason::ProcessExited => "process_exited",
                }
            }
        }

        let (exit_reason, wait_result) = tokio::select! {
            _ = &mut cancel_rx => {
                tracing::info!(%run_id, "[run_execution_process] cancel requested");
                if let Some(cancel) = executor_cancel.as_ref() {
                    cancel.cancel();
                }
                // Let an agent that settles its own turn do so first.
                if let Some(grace) = stop_grace {
                    let _ = tokio::time::timeout(grace, &mut exit_signal_future).await;
                }
                let mut child_guard = child_arc.write().await;
                let _ = child_guard.terminate().await;
                let wait_result = child_guard.wait().await;
                (ExitReason::Cancelled, wait_result)
            }
            exit_result = &mut exit_signal_future => {
                let reason = match exit_result {
                    Ok(ExecutorExitResult::Success) => {
                        tracing::info!(%run_id, "[run_execution_process] exit signal received (success), killing process");
                        ExitReason::ExitSignalSuccess
                    }
                    Ok(ExecutorExitResult::Failure) => {
                        tracing::info!(%run_id, "[run_execution_process] exit signal received (failure), killing process");
                        ExitReason::ExitSignalFailure
                    }
                    Err(_) => {
                        tracing::info!(%run_id, "[run_execution_process] exit signal channel closed, assuming success");
                        ExitReason::ExitSignalSuccess
                    }
                };
                let mut child_guard = child_arc.write().await;
                let _ = child_guard.terminate().await;
                let wait_result = child_guard.wait().await;
                (reason, wait_result)
            }
            _result = result_signaled(&mut completion_rx) => {
                tracing::info!(%run_id, "[run_execution_process] completion signaled, killing process");
                if let Some(cancel) = executor_cancel.as_ref() {
                    cancel.cancel();
                }
                let mut child_guard = child_arc.write().await;
                if let Err(e) = child_guard.terminate().await {
                    tracing::warn!(%run_id, error = %e, "[run_execution_process] kill failed (process may have already exited)");
                }
                let wait_result = child_guard.wait().await;
                tracing::debug!(%run_id, success = wait_result.is_ok(), "[run_execution_process] wait after kill");
                (ExitReason::CompletionSignaled, wait_result)
            }
            status = async {
                let mut child_guard = child_arc.write().await;
                child_guard.wait().await
            } => {
                tracing::debug!(%run_id, success = status.is_ok(), "[run_execution_process] child.wait() completed");
                (ExitReason::ProcessExited, status)
            },
        };

        tracing::debug!(%run_id, success = wait_result.is_ok(), "[run_execution_process] select! completed");

        let process_exit = match wait_result {
            Ok(exit) => exit,
            Err(e) => {
                tracing::error!(%run_id, error = %e, "[run_execution_process] select! returned error");
                return Err(ContainerError::Other(anyhow!("process wait failed: {}", e)));
            }
        };

        let exit_code = match exit_reason {
            ExitReason::CompletionSignaled | ExitReason::ExitSignalSuccess => {
                tracing::debug!(%run_id, "[run_execution_process] treating as successful completion");
                Some(0) // Treat as successful completion
            }
            ExitReason::ExitSignalFailure => {
                tracing::debug!(%run_id, "[run_execution_process] treating as failure (exit signal indicated failure)");
                Some(1) // Treat as failure
            }
            ExitReason::Cancelled => {
                tracing::debug!(%run_id, "[run_execution_process] treating as cancelled");
                None // Will be marked as Cancelled
            }
            ExitReason::ProcessExited => {
                let code = process_exit.code;
                tracing::debug!(%run_id, ?code, "[run_execution_process] using process exit code");
                code
            }
        };

        let signal = process_exit.signal.clone();

        tracing::debug!(%run_id, ?exit_code, ?signal, "[run_execution_process] waiting for stdout/stderr tasks");

        let _ = stdout_task.await;
        let _ = stderr_task.await;

        // Collect diagnostics for the perf event
        let total_stdout_lines = stdout_lines.load(std::sync::atomic::Ordering::Relaxed);
        let stderr_last_lines: Vec<String> =
            stderr_tail.lock().map(|t| t.clone()).unwrap_or_default();
        let had_result = saw_result_message.load(std::sync::atomic::Ordering::Relaxed);
        let result_info = result_summary.lock().ok().and_then(|g| g.clone());
        let elapsed_ms = process_started_at.elapsed().as_secs_f64() * 1000.0;

        runtime::perf::record_event(
            "execution_process_exited",
            serde_json::json!({
                "task_run_id": run_id,
                "exit_reason": exit_reason.as_str(),
                "exit_code": exit_code,
                "signal": signal,
                "is_follow_up": is_follow_up,
                "duration_ms": (elapsed_ms * 100.0).round() / 100.0,
                "stdout_lines": total_stdout_lines,
                "had_result_message": had_result,
                "result_summary": result_info,
                "stderr_last_lines": stderr_last_lines,
            }),
        );

        // Warn when execution errored before reaching the API (num_turns=0)
        let is_pre_api_failure = result_info
            .as_ref()
            .map(|v| {
                let is_error = v.get("is_error").and_then(|e| e.as_bool()).unwrap_or(false);
                let num_turns = v.get("num_turns").and_then(|n| n.as_u64()).unwrap_or(1);
                is_error && num_turns == 0
            })
            .unwrap_or(false);
        if is_pre_api_failure {
            let stop_reason = result_info
                .as_ref()
                .and_then(|v| v.get("stop_reason"))
                .and_then(|v| v.as_str())
                .unwrap_or("null");
            let error_detail = result_info.as_ref().and_then(|v| v.get("error"));
            tracing::warn!(
                %run_id,
                %stop_reason,
                ?error_detail,
                is_follow_up,
                stderr_lines = stderr_last_lines.len(),
                stdout_lines = total_stdout_lines,
                "[run_execution_process] execution failed before reaching API (num_turns=0)"
            );
        }

        // Override exit_code to failure when the executor result reports is_error
        let exit_code = if exit_code == Some(0) {
            let is_result_error = result_info
                .as_ref()
                .and_then(|v| v.get("is_error"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if is_result_error {
                tracing::warn!(
                    %run_id,
                    "[run_execution_process] result has is_error=true, overriding exit_code to 1"
                );
                Some(1)
            } else {
                exit_code
            }
        } else {
            exit_code
        };

        tracing::debug!(%run_id, "[run_execution_process] appending Finished log");

        msg_store.push(LogEntry::Finished);

        // Wait for the background persistence task to flush all entries to file.
        // The Finished entry closes the broadcast channel for this task, so the
        // persistence task will naturally terminate.
        if let Err(e) = persistence_task.await {
            tracing::error!(%run_id, error = %e, "[run_execution_process] log persistence task panicked");
        }

        tracing::debug!(%run_id, "[run_execution_process] sending Exit event");

        let _ = events_tx.send(ExecutionEvent::Exit {
            id: run_id,
            code: exit_code,
            signal: signal.clone(),
        });

        tracing::debug!(%run_id, "[run_execution_process] calling finalize_run");

        // Mark the run complete (which clears the task's `active_session_id`)
        // BEFORE the auto-commit. The agent process is already gone by this
        // point, so the turn is done — the sidebar's "running" spinner must
        // resolve now. The auto-commit below is a full `git status` + `add` +
        // `commit` that can take many seconds (and stall on a large or locked
        // worktree); awaiting it before clearing `active_session_id` left the
        // sidebar spinning long after the conversation already showed the turn
        // finished. Completion visibility must not be gated on housekeeping.
        let commit_workspace = params.workspace_path.clone();
        let finalize = self
            .finalize_run(run_id, exit_code, move |status| async move {
                if status == RunStatus::Completed {
                    self.try_commit_changes(run_id, &commit_workspace).await;
                }
            })
            .await;
        if let Err(e) = finalize {
            tracing::error!(%run_id, error = %e, "[run_execution_process] mark_run_completion failed");
            return Err(e);
        }

        self.drop_execution_registry(run_id).await;

        // Completion is a broker moment: the delegation loop (handoff edge +
        // wake) settles after the auto-commit so the packet can carry the
        // commit the work landed on, and the session's queue moves on.
        self.notify_run_finished(run_id).await;

        Ok(())
    }
}

/// Spawn a background task that subscribes to a MsgStore's broadcast channel
/// and writes each log entry to a JSONL file. When a `SessionId` entry is
/// received, the task also updates `external_session_id` in the database
/// immediately — this eliminates the race condition where a follow-up request
/// arrives before the session ID has been persisted. The task terminates when
/// the broadcast channel is closed (i.e., after `LogEntry::Finished` is pushed
/// and the MsgStore is dropped or no more senders remain).
fn spawn_log_persistence_task(
    logs_dir: PathBuf,
    task_run_id: Uuid,
    msg_store: Arc<MsgStore>,
    db_pool: sqlx::SqlitePool,
    executor_session_id: Uuid,
) -> JoinHandle<()> {
    // Subscribe synchronously before spawning so that entries pushed between
    // spawn and task execution are not lost.
    let rx = msg_store.subscribe();
    tokio::spawn(async move {
        let mut writer = match ExecutionLogWriter::new(&logs_dir, task_run_id).await {
            Ok(w) => w,
            Err(e) => {
                error!(
                    %task_run_id,
                    error = %e,
                    "failed to create log writer"
                );
                return;
            }
        };

        let mut last_session_id: Option<String> = None;
        let mut rx = rx;
        loop {
            match rx.recv().await {
                Ok(entry) => {
                    let is_finished = matches!(entry, LogEntry::Finished);

                    // Capture external_session_id inline as soon as it appears
                    // in the stream so persisted session state stays current.
                    if let LogEntry::SessionId(ref ext_session_id) = entry {
                        if last_session_id.as_deref() != Some(ext_session_id.as_str()) {
                            if let Err(err) = sqlx::query(
                                "UPDATE task_sessions SET external_session_id = ?, updated_at = datetime('now') WHERE id = ?",
                            )
                            .bind(ext_session_id.as_str())
                            .bind(executor_session_id)
                            .execute(&db_pool)
                            .await
                            {
                                warn!(
                                    %executor_session_id,
                                    error = %err,
                                    "failed to update external_session_id from stream"
                                );
                            }
                            last_session_id = Some(ext_session_id.clone());
                        }
                    }

                    if let Err(e) = writer.append_entry(&entry).await {
                        error!(
                            %task_run_id,
                            error = %e,
                            "failed to persist log entry"
                        );
                    }
                    if is_finished {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    warn!(
                        %task_run_id,
                        skipped = n,
                        "log persistence lagged, entries lost"
                    );
                }
            }
        }
    })
}

#[async_trait]
impl ContainerService for LocalContainerService {
    async fn start_execution(&self, params: ExecutionStartParams) -> Result<(), ContainerError> {
        {
            let executions = self.executions.read().await;
            if executions.contains_key(&params.task_run_id) {
                return Err(ContainerError::ExecutionAlreadyRunning(params.task_run_id));
            }
        }

        let (cancel_tx, cancel_rx) = oneshot::channel();
        let service = self.clone();
        let events_tx = {
            let mut map = self.event_channels.write().await;
            map.entry(params.task_run_id)
                .or_insert_with(|| broadcast::channel(256).0)
                .clone()
        };

        let run_id = params.task_run_id;

        // The run's log store is normally registered with its row, because
        // clients open the log stream as soon as the row reaches them. Keep
        // that store so those streams receive this execution's log and end.
        let msg_store = self
            .msg_stores
            .write()
            .await
            .entry(run_id)
            .or_insert_with(|| Arc::new(MsgStore::new()))
            .clone();

        // Gate the worker on registration so it can never finalize-and-remove
        // its own execution handle before this function has inserted it (the
        // spawned task may start on another runtime thread the instant it is
        // spawned, and a fast failure would otherwise race the insert below).
        let (registered_tx, registered_rx) = oneshot::channel::<()>();

        let handle = tokio::spawn(async move {
            if registered_rx.await.is_err() {
                return;
            }

            // Run the execution and finalize on EVERY terminal outcome. The
            // normal completion path inside `run_execution_process` clears the
            // session pointer itself; catching the error and panic paths here
            // guarantees `active_session_id` is never left set, so the sidebar's
            // running indicator always resolves without a restart.
            let outcome = AssertUnwindSafe(service.run_execution_process(
                params,
                events_tx.clone(),
                cancel_rx,
                msg_store.clone(),
            ))
            .catch_unwind()
            .await;

            let failure = match outcome {
                Ok(Ok(())) => None,
                Ok(Err(err)) => Some(err.to_string()),
                Err(_) => Some("execution task panicked".to_string()),
            };

            if let Some(message) = failure {
                error!(%run_id, error = %message, "execution failed; finalizing run");
                runtime::perf::record_event(
                    "execution_process_error",
                    serde_json::json!({
                        "task_run_id": run_id,
                        "error": message,
                    }),
                );
                // The agent's log cannot say why chro lost it: record the
                // reason for later replays and show it to current readers.
                if let Err(err) = TaskRun::record_failure(service.db.pool(), run_id, &message).await
                {
                    error!(%run_id, error = %err, "failed to record why the execution failed");
                }
                msg_store.push_patch(log_types::run_failure_patch(&msg_store.history(), &message));
                let _ = events_tx.send(ExecutionEvent::Error {
                    id: run_id,
                    message,
                });
                service.finalize_failed_execution(run_id).await;
            }
        });

        {
            let mut executions = self.executions.write().await;
            executions.insert(
                run_id,
                ExecutionHandle {
                    cancel: cancel_tx,
                    join: handle,
                },
            );
        }
        // Release the worker now that its handle is registered.
        let _ = registered_tx.send(());
        Ok(())
    }

    async fn cancel_execution(&self, task_run_id: Uuid) -> Result<(), ContainerError> {
        use std::time::Duration;

        if let Err(e) = self.mark_run_completion(task_run_id, None).await {
            tracing::warn!(
                "Failed to update task run status to Cancelled for {}: {}",
                task_run_id,
                e
            );
        }

        let handle = {
            let mut executions = self.executions.write().await;
            executions.remove(&task_run_id)
        };

        if let Some(handle) = handle {
            let _ = handle.cancel.send(());

            let graceful_result = tokio::time::timeout(Duration::from_secs(5), handle.join).await;

            match graceful_result {
                Ok(Ok(())) => {
                    tracing::debug!(
                        "Process {} exited gracefully after cancel signal",
                        task_run_id
                    );
                }
                Ok(Err(e)) => {
                    tracing::info!("Error waiting for process {}: {}", task_run_id, e);
                }
                Err(_) => {
                    tracing::debug!(
                        "Graceful shutdown timed out for process {}, will force kill",
                        task_run_id
                    );
                }
            }
        }

        let child = {
            let mut store = self.child_store.write().await;
            store.remove(&task_run_id)
        };

        if let Some(child_arc) = child {
            let mut child_guard = child_arc.write().await;
            if let Err(e) = child_guard.terminate().await {
                tracing::error!(
                    "Failed to terminate process for task_run_id {}: {}",
                    task_run_id,
                    e
                );
            }
        }

        self.event_channels.write().await.remove(&task_run_id);

        if let Some(msg_store) = self.msg_stores.write().await.remove(&task_run_id) {
            msg_store.push(LogEntry::Finished);
        }

        Ok(())
    }

    async fn release_task_run(&self, task_run_id: Uuid) {
        self.event_channels.write().await.remove(&task_run_id);
        if let Some(msg_store) = self.msg_stores.write().await.remove(&task_run_id) {
            msg_store.push(LogEntry::Finished);
        }
    }

    async fn execution_event_stream(
        &self,
        task_run_id: Uuid,
    ) -> Result<ExecutionEventStream, ContainerError> {
        let receiver = {
            let map = self.event_channels.read().await;
            map.get(&task_run_id)
                .ok_or(ContainerError::ExecutionNotRunning(task_run_id))?
                .subscribe()
        };
        Ok(BroadcastStream::new(receiver))
    }

    async fn cleanup_orphan_executions(&self) -> Result<(), ContainerError> {
        // This is primarily a startup sweep, when the registry is empty and
        // every Running/Pending row really was owned by the previous process.
        // Keep the live-set guard anyway: calling this maintenance hook on a
        // running server must never make its workers disappear from the UI.
        let mut live_run_ids = self
            .executions
            .read()
            .await
            .keys()
            .copied()
            .collect::<HashSet<_>>();
        live_run_ids.extend(self.held_runs.read().await.iter().copied());
        let candidates =
            sqlx::query_scalar::<_, Uuid>("SELECT id FROM task_runs WHERE status IN (?, ?)")
                .bind(RunStatus::Running)
                .bind(RunStatus::Pending)
                .fetch_all(self.db.pool())
                .await?;

        let mut orphaned_run_ids = Vec::new();
        for run_id in candidates {
            if live_run_ids.contains(&run_id) {
                continue;
            }
            let affected = sqlx::query(
                "UPDATE task_runs
                 SET status = ?, completed_at = COALESCE(completed_at, datetime('now')), updated_at = datetime('now')
                 WHERE id = ? AND status IN (?, ?)",
            )
            .bind(RunStatus::Failed)
            .bind(run_id)
            .bind(RunStatus::Running)
            .bind(RunStatus::Pending)
            .execute(self.db.pool())
            .await?;
            if affected.rows_affected() > 0 {
                orphaned_run_ids.push(run_id);
            }
        }
        if !orphaned_run_ids.is_empty() {
            tracing::info!(
                count = orphaned_run_ids.len(),
                "marked orphaned executions as failed"
            );
        }

        let mut finalized_tasks = 0_u64;
        for run_id in orphaned_run_ids {
            finalized_tasks += sqlx::query(
                "UPDATE task_records
                 SET status = ?, active_session_id = NULL, awaiting_input = 0, updated_at = datetime('now', 'subsec')
                 WHERE active_session_id IN (
                     SELECT id FROM task_sessions WHERE task_run_id = ?
                 )",
            )
            .bind(TaskStatus::Failed)
            .bind(run_id)
            .execute(self.db.pool())
            .await?
            .rows_affected();
        }
        if finalized_tasks > 0 {
            tracing::info!(
                count = finalized_tasks,
                "finalized orphaned tasks: status set to Failed and active_session_id cleared"
            );
        }

        // A task can also be stranded in-progress with no session pointer at
        // all (a create that never reached the session insert). Nothing is
        // running at startup, so every remaining in-progress task is stale.
        let stranded_tasks = sqlx::query(
            "UPDATE task_records
             SET status = ?, active_session_id = NULL, awaiting_input = 0, updated_at = datetime('now', 'subsec')
             WHERE status = ? AND active_session_id IS NULL
               AND NOT EXISTS (
                   SELECT 1 FROM task_runs
                   WHERE task_id = task_records.id AND status IN (?, ?)
               )",
        )
        .bind(TaskStatus::Failed)
        .bind(TaskStatus::InProgress)
        .bind(RunStatus::Pending)
        .bind(RunStatus::Running)
        .execute(self.db.pool())
        .await?;
        if stranded_tasks.rows_affected() > 0 {
            tracing::info!(
                count = stranded_tasks.rows_affected(),
                "finalized stranded in-progress tasks with no running execution"
            );
        }

        Ok(())
    }

    async fn stream_diff(
        &self,
        task_run_id: Uuid,
        stats_only: bool,
    ) -> Result<BoxStream<'static, Result<LogEntry, std::io::Error>>, ContainerError> {
        self.stream_diff_scoped(task_run_id, stats_only, log_types::DiffScope::Branch)
            .await
    }

    async fn stream_diff_scoped(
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
                    return self
                        .create_merged_diff_stream(&project_repo_path, commit, stats_only)
                        .await;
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
        let events = self.worktree_watchers.subscribe(workspace_path.clone());
        let handle =
            diff_stream::create(self.git.clone(), workspace_path, base, stats_only, events).await?;

        let msg_store_stream: BoxStream<'static, Result<LogEntry, std::io::Error>> = {
            let store = {
                let map = self.msg_stores.read().await;
                map.get(&task_run_id).cloned()
            };

            if let Some(store) = store {
                store
                    .history_plus_stream()
                    .filter_map(|entry| async move {
                        match &entry {
                            LogEntry::JsonPatch(value) if patch_targets_live_panels(value) => {
                                Some(Ok(entry))
                            }
                            _ => None,
                        }
                    })
                    .boxed()
            } else {
                stream::empty::<Result<LogEntry, std::io::Error>>().boxed()
            }
        };

        let diff_stream = handle.boxed();
        Ok(stream::select(msg_store_stream, diff_stream).boxed())
    }
}

impl LocalContainerService {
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

fn patch_targets_live_panels(value: &Value) -> bool {
    let Some(ops) = value.as_array() else {
        return false;
    };

    ops.iter().any(|op| {
        op.get("path")
            .and_then(Value::as_str)
            .map(|path| path.starts_with("/diffs/") || path.starts_with("/approvals/"))
            .unwrap_or(false)
    })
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

/// Resolves once the stdout reader has seen the run's closing `result`.
///
/// The reader drops the sender when stdout reaches EOF. That is not a
/// completion: an agent that prints its outcome and exits (or crashes) closes
/// stdout just before its exit status is available, and treating the drop as
/// success would race the process-exit arm and record a failed run as completed.
/// After a drop this never resolves, so the exit status decides.
async fn result_signaled(completion_rx: &mut watch::Receiver<bool>) {
    loop {
        if *completion_rx.borrow_and_update() {
            return;
        }
        if completion_rx.changed().await.is_err() {
            return std::future::pending().await;
        }
    }
}

/// Whether a stream message is the `result` that ends *our* turn.
///
/// A run submits exactly one prompt, but the agent may run more turns than
/// that in the same process, and every turn emits its own `result`. Claude
/// Code replays queued side-channel turns when a session is resumed -- most
/// visibly the notifications of background tasks that a previous process left
/// behind -- and those are tagged with an `origin`; the reply to the submitted
/// prompt carries none. Closing the run on a side-channel `result` terminates
/// the CLI while the prompt's own turn is still streaming, which the CLI
/// reports back as `error_during_execution` /
/// `terminal_reason: aborted_streaming` and the UI renders as a raw error
/// blob. Anything the agent did not produce for our prompt is therefore
/// ignored here; if a future origin ever tags the prompt turn itself, the run
/// still finishes through the process's own exit.
fn result_closes_run(payload: &Value) -> bool {
    payload.get("type").and_then(Value::as_str) == Some("result") && payload.get("origin").is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{SubsecRound, Utc};

    use db::models::{AgentProfile, AutomationOutcome, AutomationTrigger, TaskSession};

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
        std::fs::create_dir_all(repo.join("src/deep")).unwrap();
        std::fs::write(repo.join("src/deep/file.rs"), "first").unwrap();
        service.try_commit_changes(run_id, &repo).await;
        assert_eq!(
            TaskRecord::get(service.db.pool(), task_id)
                .await
                .unwrap()
                .home_dir
                .as_deref(),
            Some("src/deep")
        );
        std::fs::write(repo.join("README.md"), "later").unwrap();
        service.try_commit_changes(run_id, &repo).await;
        assert_eq!(
            TaskRecord::get(service.db.pool(), task_id)
                .await
                .unwrap()
                .home_dir
                .as_deref(),
            Some("src/deep")
        );
        sqlx::query("UPDATE task_records SET home_dir = '' WHERE id = ?")
            .bind(task_id)
            .execute(service.db.pool())
            .await
            .unwrap();
        std::fs::write(repo.join("src/deep/file.rs"), "next").unwrap();
        service.try_commit_changes(run_id, &repo).await;
        assert_eq!(
            TaskRecord::get(service.db.pool(), task_id)
                .await
                .unwrap()
                .home_dir
                .as_deref(),
            Some("")
        );
    }

    #[tokio::test]
    async fn a_result_signals_completion() {
        let (tx, mut rx) = watch::channel(false);
        tx.send(true).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), result_signaled(&mut rx))
            .await
            .expect("a seen result completes the run");
    }

    #[tokio::test]
    async fn stdout_ending_without_a_result_leaves_the_outcome_to_the_exit_status() {
        let (tx, mut rx) = watch::channel(false);
        drop(tx);
        let waited = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            result_signaled(&mut rx),
        )
        .await;
        assert!(waited.is_err(), "a closed stdout is not a completion");
    }

    /// Wait until a followed log stream receives the run's end marker.
    async fn sees_finished(mut followed: futures::stream::BoxStream<'static, LogEntry>) -> bool {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(entry) = followed.next().await {
                if matches!(entry, LogEntry::Finished) {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap_or(false)
    }

    /// A run's log store is registered with its row, before the executor
    /// starts, and clients follow it from then on. Starting the execution must
    /// keep that store: replacing it would strand every attached stream on a
    /// store that never receives the run's log or its end.
    #[tokio::test]
    async fn start_execution_keeps_the_log_store_clients_already_follow() {
        let (service, temp) = build_service().await;
        // No run row exists, so the execution fails at once and finalizes.
        let run_id = Uuid::new_v4();
        let registered = Arc::new(MsgStore::new());
        service
            .msg_stores
            .write()
            .await
            .insert(run_id, registered.clone());
        let followed = registered.history_plus_stream();

        service
            .start_execution(ExecutionStartParams {
                task_run_id: run_id,
                executor_session_id: Uuid::new_v4(),
                prompt: "prompt".into(),
                workspace_path: temp.path().join("missing-workspace"),
                resume_session_id: None,
                force_new_attempt: None,
                fork_session: false,
                session_title_request: None,
            })
            .await
            .unwrap();

        assert!(
            sees_finished(followed).await,
            "the stream attached before the start must see the run end"
        );
    }

    /// Releasing a run that never launched (or whose session was deleted) must
    /// end the streams attached to it rather than leave them waiting forever.
    #[tokio::test]
    async fn release_task_run_ends_attached_log_streams() {
        let (service, _temp) = build_service().await;
        let run_id = Uuid::new_v4();
        let registered = Arc::new(MsgStore::new());
        service
            .msg_stores
            .write()
            .await
            .insert(run_id, registered.clone());
        let followed = registered.history_plus_stream();

        service.release_task_run(run_id).await;

        assert!(sees_finished(followed).await);
        assert!(!service.msg_stores.read().await.contains_key(&run_id));
    }

    /// Build a `LocalContainerService` backed by a throwaway on-disk SQLite db.
    /// Only the fields the finalizer touches (`db`, the in-memory registries)
    /// matter here; the rest are constructed with cheap defaults.
    async fn build_service() -> (LocalContainerService, tempfile::TempDir) {
        let temp = tempfile::tempdir().unwrap();
        let db = DBService::new_with_path(temp.path().join("test.db"))
            .await
            .unwrap();
        let msg_stores: MsgStoreMap = Arc::new(RwLock::new(HashMap::new()));
        let approvals = Approvals::new(msg_stores.clone());
        let config = Arc::new(RwLock::new(Config::default()));
        let service = LocalContainerService::new(
            db,
            GitService::new(),
            msg_stores,
            config,
            approvals,
            temp.path().join("logs"),
            filesystem::WorktreeWatcherService::default(),
        );
        (service, temp)
    }

    /// Seed a project + task + agent profile + session + run, with the task's
    /// `active_session_id` pointing at the live session and `awaiting_input`
    /// set, mirroring a running task. The run is inserted with `run_status`.
    /// Returns `(task_id, run_id)`.
    async fn seed_running_task(
        service: &LocalContainerService,
        run_status: RunStatus,
    ) -> (Uuid, Uuid) {
        let pool = service.db.pool();

        let project = ProjectRecord::new("finalize-test", "/tmp/finalize-test");
        sqlx::query(
            "INSERT INTO project_records (id, name, git_repo_path, created_at, updated_at)
             VALUES (?, ?, ?, datetime('now'), datetime('now'))",
        )
        .bind(project.id)
        .bind(&project.name)
        .bind(&project.git_repo_path)
        .execute(pool)
        .await
        .unwrap();

        // Insert the task with no session pointer first: the FK is circular
        // (task_records.active_session_id -> task_sessions.id -> task_records.id),
        // so the session pointer is wired up last.
        let task = TaskRecord::new(project.id, "stuck running task", None);
        task.insert(pool).await.unwrap();

        let agent_id = AgentProfile::ensure_default_desktop_profile(pool)
            .await
            .unwrap();

        let mut run = TaskRun::new_local(task.id, None);
        run.status = run_status;
        run.insert(pool).await.unwrap();

        let session = TaskSession::new(task.id, agent_id, Some("prompt".to_string()));
        sqlx::query(
            "INSERT INTO task_sessions (id, task_id, task_run_id, agent_profile_id, prompt, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, datetime('now'), datetime('now'))",
        )
        .bind(session.id)
        .bind(session.task_id)
        .bind(run.id)
        .bind(session.agent_profile_id)
        .bind(&session.prompt)
        .execute(pool)
        .await
        .unwrap();

        sqlx::query(
            "UPDATE task_records SET active_session_id = ?, awaiting_input = 1 WHERE id = ?",
        )
        .bind(session.id)
        .bind(task.id)
        .execute(pool)
        .await
        .unwrap();

        (task.id, run.id)
    }

    /// A held run has no execution, yet the orphan sweep keeps it running
    /// and it has a live log store; an unheld run beside it is still failed.
    #[tokio::test]
    async fn the_orphan_sweep_keeps_a_held_run_and_fails_the_rest() {
        let (service, _temp) = build_service().await;
        let pool = service.db.pool();
        let (task_id, held) = seed_running_task(&service, RunStatus::Running).await;
        let mut orphan = TaskRun::new_local(task_id, None);
        orphan.status = RunStatus::Running;
        orphan.insert(pool).await.unwrap();

        let patch = LogEntry::JsonPatch(serde_json::json!([
            { "op": "add", "path": "/entries/0", "value": { "content": "so far" } }
        ]));
        service
            .hold_run(held, vec![patch.clone(), LogEntry::Finished])
            .await;
        service.hold_run(held, Vec::new()).await;
        service.cleanup_orphan_executions().await.unwrap();
        let store = service.msg_stores.read().await[&held].clone();
        assert_eq!(store.history(), vec![patch], "history kept, never finished");

        let held_run = TaskRun::get(pool, held).await.unwrap();
        assert_eq!(held_run.status, RunStatus::Running);
        assert_eq!(held_run.completed_at, None);
        assert!(service.msg_stores.read().await.contains_key(&held));
        assert_eq!(
            TaskRun::get(pool, orphan.id).await.unwrap().status,
            RunStatus::Failed
        );
        let task = TaskRecord::find_by_id(pool, task_id)
            .await
            .unwrap()
            .unwrap();
        assert!(
            task.active_session_id.is_some(),
            "the held session stays active"
        );
    }

    /// A row in a session list shows what the session last had to say, and a
    /// scheduled run with nothing to report says nothing.
    #[tokio::test]
    async fn a_scheduled_run_with_nothing_to_report_leaves_the_last_summary() {
        let (service, _temp) = build_service().await;
        let pool = service.db.pool();
        let (task_id, person_run) = seed_running_task(&service, RunStatus::Completed).await;
        let project_id = TaskRecord::find_by_id(pool, task_id)
            .await
            .unwrap()
            .unwrap()
            .project_id;
        sqlx::query(
            "INSERT INTO automations (id, project_id, name, prompt, rrule, dtstart, timezone)
             VALUES (?, ?, 'deps', 'check', 'FREQ=DAILY', datetime('now'), 'UTC')",
        )
        .bind(Uuid::nil())
        .bind(project_id)
        .execute(pool)
        .await
        .unwrap();
        let scheduled_run = TaskRun::new_local(task_id, None);
        scheduled_run.insert(pool).await.unwrap();
        let mut occurrence = AutomationRun::new(
            Uuid::nil(),
            Utc::now(),
            AutomationTrigger::Schedule,
            AutomationOutcome::Running,
        );
        occurrence.task_run_id = Some(scheduled_run.id);
        occurrence.insert(pool).await.unwrap();

        for (run_id, reply, shown) in [
            (scheduled_run.id, "tokio moved", "tokio moved"),
            (scheduled_run.id, "NO_REPORT", "tokio moved"),
            // Elsewhere the words are the agent's own.
            (person_run, "NO_REPORT", "NO_REPORT"),
        ] {
            let line = serde_json::json!({
                "type": "assistant",
                "message": {"role": "assistant", "content": [{"type": "text", "text": reply}]},
            });
            service
                .append_logs(run_id, &[LogEntry::Stdout(format!("{line}\n"))])
                .await
                .unwrap();
            service
                .record_run_outcome(run_id, task_id, true)
                .await
                .unwrap();
            let task = TaskRecord::find_by_id(pool, task_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(task.last_summary.as_deref(), Some(shown));
        }

        // Any agent's reply is read, not only Claude Code's stream.
        let mut hermes_run = TaskRun::new_local(task_id, None);
        hermes_run.executor_label = Some(r#"{"executor":"HERMES"}"#.to_string());
        hermes_run.insert(pool).await.unwrap();
        let chunk = serde_json::json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {"sessionId": "s", "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "tokio 1.48.3 is listed."},
            }},
        });
        service
            .append_logs(hermes_run.id, &[LogEntry::Stdout(format!("{chunk}\n"))])
            .await
            .unwrap();
        service
            .record_run_outcome(hermes_run.id, task_id, true)
            .await
            .unwrap();
        let task = TaskRecord::find_by_id(pool, task_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            task.last_summary.as_deref(),
            Some("tokio 1.48.3 is listed.")
        );
    }

    /// The core regression: when an execution ends abnormally, the finalizer
    /// must clear the task's `active_session_id`/`awaiting_input` (so the
    /// sidebar's running indicator resolves) and drop the in-memory registry,
    /// rather than leaving the row stuck "running" until a restart.
    #[tokio::test]
    async fn finalize_failed_execution_clears_running_session() {
        let (service, _temp) = build_service().await;
        let (task_id, run_id) = seed_running_task(&service, RunStatus::Running).await;

        // Seed the in-memory registry as if the run were live.
        service
            .event_channels
            .write()
            .await
            .insert(run_id, broadcast::channel(4).0);
        service.executions.write().await.insert(
            run_id,
            ExecutionHandle {
                cancel: oneshot::channel().0,
                join: tokio::spawn(async {}),
            },
        );

        service.finalize_failed_execution(run_id).await;

        let task_after = TaskRecord::find_by_id(service.db.pool(), task_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(task_after.active_session_id, None);
        assert_eq!(task_after.status, TaskStatus::Failed);
        assert!(!task_after.awaiting_input);

        let run_after = TaskRun::find_by_id(service.db.pool(), run_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run_after.status, RunStatus::Failed);

        assert!(!service.event_channels.read().await.contains_key(&run_id));
        assert!(!service.executions.read().await.contains_key(&run_id));
    }

    /// A run that already reached a terminal state through another path (e.g.
    /// cancellation) keeps its real outcome; the finalizer must not clobber it
    /// to Failed, but it must still clear the dangling session pointer.
    #[tokio::test]
    async fn finalize_failed_execution_preserves_terminal_run_status() {
        let (service, _temp) = build_service().await;
        let (task_id, run_id) = seed_running_task(&service, RunStatus::Cancelled).await;

        service.finalize_failed_execution(run_id).await;

        let run_after = TaskRun::find_by_id(service.db.pool(), run_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run_after.status, RunStatus::Cancelled);

        let task_after = TaskRecord::find_by_id(service.db.pool(), task_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(task_after.active_session_id, None);
        assert_eq!(task_after.status, TaskStatus::Completed);
    }

    /// A late completion from an older overlapping run must not clear the
    /// session pointer that drives the newer run's spinner and Stop button.
    #[tokio::test]
    async fn older_run_completion_preserves_newer_active_session() {
        let (service, _temp) = build_service().await;
        let (task_id, older_run_id) = seed_running_task(&service, RunStatus::Running).await;
        let pool = service.db.pool();

        let mut newer_run = TaskRun::new_local(task_id, Some("follow-up".to_string()));
        newer_run.status = RunStatus::Running;
        newer_run.insert(pool).await.unwrap();

        let agent_id = AgentProfile::ensure_default_desktop_profile(pool)
            .await
            .unwrap();
        let newer_session = TaskSession::new(task_id, agent_id, Some("newer prompt".to_string()));
        sqlx::query(
            "INSERT INTO task_sessions
             (id, task_id, task_run_id, agent_profile_id, prompt, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, datetime('now'), datetime('now'))",
        )
        .bind(newer_session.id)
        .bind(task_id)
        .bind(newer_run.id)
        .bind(newer_session.agent_profile_id)
        .bind(&newer_session.prompt)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE task_records
             SET status = ?, active_session_id = ?, awaiting_input = 1
             WHERE id = ?",
        )
        .bind(TaskStatus::InProgress)
        .bind(newer_session.id)
        .bind(task_id)
        .execute(pool)
        .await
        .unwrap();

        let status = service
            .mark_run_completion(older_run_id, Some(0))
            .await
            .unwrap();
        assert_eq!(status, RunStatus::Completed);

        let task_after = TaskRecord::find_by_id(pool, task_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(task_after.status, TaskStatus::InProgress);
        assert_eq!(task_after.active_session_id, Some(newer_session.id));
        assert!(task_after.awaiting_input);
    }

    /// The UI settles a just-sent turn once the task row shows no active
    /// session AND was updated after the send. A turn that ends in the same
    /// second it was sent would fail that comparison forever if the clear
    /// truncated `updated_at` to whole seconds.
    #[tokio::test]
    async fn run_completion_stamps_task_with_subsecond_time() {
        let (service, _temp) = build_service().await;
        let (task_id, run_id) = seed_running_task(&service, RunStatus::Running).await;
        // SQLite's subsecond time has millisecond resolution.
        let sent_at = Utc::now().trunc_subsecs(3);

        service.mark_run_completion(run_id, Some(0)).await.unwrap();

        let task_after = TaskRecord::find_by_id(service.db.pool(), task_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(task_after.active_session_id, None);
        assert!(
            task_after.updated_at.timestamp_millis() >= sent_at.timestamp_millis(),
            "updated_at {} precedes the send at {}",
            task_after.updated_at,
            sent_at
        );
    }

    /// Once a run is terminal, a delayed process-exit notification cannot
    /// rewrite the recorded outcome.
    #[tokio::test]
    async fn process_exit_does_not_rewrite_terminal_run_status() {
        let (service, _temp) = build_service().await;
        let (_task_id, run_id) = seed_running_task(&service, RunStatus::Failed).await;

        let status = service.mark_run_completion(run_id, Some(0)).await.unwrap();
        assert_eq!(status, RunStatus::Failed);

        let run_after = TaskRun::find_by_id(service.db.pool(), run_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run_after.status, RunStatus::Failed);
        assert_eq!(run_after.exit_code, None);
    }

    #[tokio::test]
    async fn housekeeping_observes_the_run_already_completed() {
        let (service, _temp) = build_service().await;
        let (task_id, run_id) = seed_running_task(&service, RunStatus::Running).await;
        let pool = service.db.pool();
        let before = TaskRecord::find_by_id(pool, task_id)
            .await
            .unwrap()
            .unwrap();
        assert!(before.active_session_id.is_some());

        let seen_active_session = Arc::new(RwLock::new(None));
        let observer = seen_active_session.clone();
        let status = service
            .finalize_run(run_id, Some(0), move |_status| async move {
                let task = TaskRecord::find_by_id(pool, task_id)
                    .await
                    .unwrap()
                    .unwrap();
                *observer.write().await = Some(task.active_session_id);
            })
            .await
            .unwrap();
        assert_eq!(status, RunStatus::Completed);
        assert_eq!(*seen_active_session.read().await, Some(None));
    }

    /// Seed a project + task + run with the given statuses and NO session row,
    /// mirroring a create request that was cancelled mid-provisioning (task
    /// inserted, run never launched). Returns `(task_id, run_id)`.
    async fn seed_task_without_session(
        service: &LocalContainerService,
        task_status: TaskStatus,
        run_status: RunStatus,
    ) -> (Uuid, Uuid) {
        let pool = service.db.pool();

        let project = ProjectRecord::new("orphan-test", "/tmp/orphan-test");
        sqlx::query(
            "INSERT INTO project_records (id, name, git_repo_path, created_at, updated_at)
             VALUES (?, ?, ?, datetime('now'), datetime('now'))",
        )
        .bind(project.id)
        .bind(&project.name)
        .bind(&project.git_repo_path)
        .execute(pool)
        .await
        .unwrap();

        let task = TaskRecord::new(project.id, "aborted create", None);
        task.insert(pool).await.unwrap();
        TaskRecord::update_status(pool, task.id, task_status)
            .await
            .unwrap();

        let mut run = TaskRun::new_local(task.id, None);
        run.status = run_status;
        run.insert(pool).await.unwrap();

        (task.id, run.id)
    }

    /// The zombie-session regression: a create request aborted mid-provisioning
    /// (client navigated away before detached handlers existed) left a Pending
    /// run and an in-progress task with no session. Startup cleanup must
    /// finalize both, or the session stays a spinner forever across restarts.
    #[tokio::test]
    async fn cleanup_finalizes_pending_orphan_run_and_stranded_task() {
        let (service, _temp) = build_service().await;
        let (task_id, run_id) =
            seed_task_without_session(&service, TaskStatus::InProgress, RunStatus::Pending).await;

        service.cleanup_orphan_executions().await.unwrap();

        let run_after = TaskRun::find_by_id(service.db.pool(), run_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run_after.status, RunStatus::Failed);
        assert!(run_after.completed_at.is_some());

        let task_after = TaskRecord::find_by_id(service.db.pool(), task_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(task_after.status, TaskStatus::Failed);
        assert_eq!(task_after.active_session_id, None);
        assert!(!task_after.awaiting_input);
    }

    /// Running orphans keep being swept (pre-existing behavior).
    #[tokio::test]
    async fn cleanup_still_fails_running_orphan_runs() {
        let (service, _temp) = build_service().await;
        let (task_id, run_id) = seed_running_task(&service, RunStatus::Running).await;

        service.cleanup_orphan_executions().await.unwrap();

        let run_after = TaskRun::find_by_id(service.db.pool(), run_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run_after.status, RunStatus::Failed);

        let task_after = TaskRecord::find_by_id(service.db.pool(), task_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(task_after.status, TaskStatus::Failed);
        assert_eq!(task_after.active_session_id, None);
    }

    /// The maintenance hook can be called while the server is live. Runs in
    /// its execution registry are workers, not startup orphans.
    #[tokio::test]
    async fn cleanup_preserves_registered_live_execution() {
        let (service, _temp) = build_service().await;
        let (task_id, run_id) = seed_running_task(&service, RunStatus::Running).await;
        TaskRecord::update_status(service.db.pool(), task_id, TaskStatus::InProgress)
            .await
            .unwrap();
        service.executions.write().await.insert(
            run_id,
            ExecutionHandle {
                cancel: oneshot::channel().0,
                join: tokio::spawn(async {}),
            },
        );

        service.cleanup_orphan_executions().await.unwrap();

        let run_after = TaskRun::find_by_id(service.db.pool(), run_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run_after.status, RunStatus::Running);

        let task_after = TaskRecord::find_by_id(service.db.pool(), task_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(task_after.status, TaskStatus::InProgress);
        assert!(task_after.active_session_id.is_some());
        assert!(task_after.awaiting_input);
    }

    /// Terminal state is untouched: completed work must not be rewritten as
    /// failed by the startup sweep.
    #[tokio::test]
    async fn cleanup_leaves_completed_runs_and_tasks_alone() {
        let (service, _temp) = build_service().await;
        let (task_id, run_id) =
            seed_task_without_session(&service, TaskStatus::Completed, RunStatus::Completed).await;

        service.cleanup_orphan_executions().await.unwrap();

        let run_after = TaskRun::find_by_id(service.db.pool(), run_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run_after.status, RunStatus::Completed);

        let task_after = TaskRecord::find_by_id(service.db.pool(), task_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(task_after.status, TaskStatus::Completed);
    }

    #[test]
    fn cancelled_run_marks_task_completed() {
        assert_eq!(
            task_status_for_terminal_run_status(RunStatus::Cancelled),
            Some(TaskStatus::Completed)
        );
    }

    /// The reply to the submitted prompt ends the run.
    #[test]
    fn prompt_result_closes_run() {
        let payload = serde_json::json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "num_turns": 4,
            "stop_reason": "end_turn",
            "result": "done",
        });
        assert!(result_closes_run(&payload));
    }

    /// Regression: a resumed session flushes the notifications of background
    /// tasks orphaned by a previous process, and that turn's `result` arrives
    /// before the prompt has even started streaming. Ending the run there
    /// killed the CLI mid-turn and surfaced `error_during_execution`.
    #[test]
    fn side_channel_result_does_not_close_run() {
        let payload = serde_json::json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "num_turns": 0,
            "duration_ms": 69,
            "result": "",
            "origin": { "kind": "task-notification" },
        });
        assert!(!result_closes_run(&payload));
    }

    /// Everything that is not a `result` streams through untouched.
    #[test]
    fn non_result_message_does_not_close_run() {
        let payload = serde_json::json!({ "type": "system", "subtype": "init" });
        assert!(!result_closes_run(&payload));

        let unparsed = Value::String("not json at all".to_string());
        assert!(!result_closes_run(&unparsed));
    }

    #[test]
    fn terminal_run_status_maps_to_task_status() {
        assert_eq!(
            task_status_for_terminal_run_status(RunStatus::Completed),
            Some(TaskStatus::Completed)
        );
        assert_eq!(
            task_status_for_terminal_run_status(RunStatus::Failed),
            Some(TaskStatus::Failed)
        );
        assert_eq!(
            task_status_for_terminal_run_status(RunStatus::Pending),
            None
        );
        assert_eq!(
            task_status_for_terminal_run_status(RunStatus::Running),
            None
        );
    }
}
