use executors::AgentExecutionExt;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use chrono::Utc;
use db::models::SessionLocation;
use db::{
    models::{
        AgentProfile, ForkAnchor, ForkMode, HandoffInfo, PrStatusUpdate, ProjectRecord,
        TaskContextRef, TaskContextRefInput, TaskMerge, TaskRecord, TaskRun, TaskSession,
    },
    types::{ArchiveReason, MergeStatus, RunStatus, TaskStatus},
};
use git::BranchInfo;
use image::ImageService;
use log_types::LogEntry;
use serde::{Deserialize, Serialize};
use serde_json;
use server_contract::{operator::api::DelegateWorkspace, ExecutionLocation};
use server_contract::{BaseCodingAgent, ExecutorProfileId};
use skills::{apply_materialized_skills, SkillRegistry};
use sqlx::{Pool, Sqlite};
use tracing::{info, warn};
use uuid::Uuid;

use worktree::{generate_attempt_branch_name, worktree_dir_name, EnsureOptions};

use config::{render_merge_commit_template, DEFAULT_MERGE_COMMIT_TEMPLATE};

use crate::{
    execution::ExecutionStartParams,
    session_context::{apply_session_context, run_status_label, SessionContextDigest},
    shared_workspace::SharedWorkspace,
    LocalRuntime, RuntimeError,
};

const FOLLOW_UP_MISSING_SESSION_ID_ERROR: &str =
    "cannot follow up because the previous executor session id is not available yet";

#[derive(Debug, Clone)]
pub struct MergeOutcome {
    pub merge_commit: String,
    pub target_branch: String,
}

/// What deleting a session removes beyond its conversation and logs.
#[derive(Debug, Clone, Serialize)]
pub struct SessionDeletePlan {
    /// The session's branch, which the delete keeps.
    pub branch: Option<String>,
    /// Worktrees only this session uses; they are removed with it.
    pub worktrees: Vec<String>,
    /// Uncommitted and untracked files across those worktrees, lost with
    /// them. `None` when a worktree's status could not be read.
    pub uncommitted_files: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct TaskRunBranchStatus {
    pub commits_ahead: Option<usize>,
    pub commits_behind: Option<usize>,
    /// Whether merging would change the target at all. Commits ahead are not
    /// enough: they can cancel out or already be contained in the target, and
    /// such a merge is refused as "nothing to merge". `None` when unknown.
    pub has_changes_to_merge: Option<bool>,
    pub target_branch: Option<String>,
    pub is_rebase_in_progress: bool,
    pub merges: Vec<TaskMerge>,
    pub conflicted_files: Vec<String>,
    pub conflict_op: Option<git::ConflictOp>,
}

#[derive(Debug, Clone)]
pub struct RebaseOutcome {
    pub new_base_branch: String,
}

/// Where a forked session does its work.
///
/// Only offered for git projects. General chats and non-git projects always
/// share the source directory, so the caller has nothing to choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForkWorkspace {
    /// Keep working in the source's directory.
    Same,
    /// Cut a worktree from the anchor commit, so the branch can diverge without
    /// touching the source's files.
    NewWorktree,
}

#[derive(Debug, Clone)]
pub struct ForkOutcome {
    pub task: TaskRecord,
    /// Whether the conversation will be duplicated or degraded to a digest.
    /// Resolved at fork time so the UI can explain a degrade immediately.
    pub mode: ForkMode,
}

/// How a forked task picks up its source on its very first turn.
///
/// Decided when that turn starts (not at fork time) because it depends on the
/// executor the user chose for it: the same fork resumes natively for its
/// origin executor and degrades to a digest for a different one.
enum ForkStart {
    /// Resume the source session under a new id (`--fork-session` / rollout
    /// copy). Full context carries over live.
    Native { resume_session_id: String },
    /// Inline a digest of the source into the prompt. Used when the executor
    /// cannot duplicate the session, or it was switched, or the source ended
    /// resume-unsafe.
    Digest { source_task_id: Uuid },
}

#[derive(Debug, Clone)]
pub struct TaskRunWithTask {
    pub run: TaskRun,
    pub task: TaskRecord,
}

#[derive(Debug, Clone)]
pub struct TaskRunTaskProject {
    pub run: TaskRun,
    pub task: TaskRecord,
    pub project: ProjectRecord,
}

#[derive(Debug, Clone)]
pub struct ExecutionSessionStart {
    pub task_run: TaskRun,
    pub task: TaskRecord,
    pub project: ProjectRecord,
    pub executor_session_id: Uuid,
}

fn home_dir_from_refs(context_refs: &[TaskContextRefInput]) -> Option<String> {
    context_refs
        .iter()
        .filter(|context_ref| context_ref.kind == "directory")
        .find_map(|context_ref| context_ref.path.as_deref())
        .and_then(git::normalize_home_dir)
}

#[derive(Debug, Clone)]
pub struct StartExecutionSessionParams {
    pub execution_location: Option<ExecutionLocation>,
    pub prompt: Option<String>,
    pub workspace_path: PathBuf,
    pub resume_session_id: Option<String>,
    pub force_new_attempt: Option<bool>,
    pub task_id: Option<Uuid>,
    /// Client-chosen id for a brand-new task so its optimistic row and the
    /// task row streamed during provisioning share one identity.
    pub create_task_id: Option<Uuid>,
    pub executor_profile_id: Option<ExecutorProfileId>,
    pub image_ids: Option<Vec<Uuid>>,
    /// If false, skip worktree creation and work directly in workspace_path.
    /// Defaults to true for backward compatibility.
    pub use_worktree: Option<bool>,
    /// Base branch to create the worktree from.
    /// If None, falls back to the current branch of the workspace (then "main").
    pub target_branch: Option<String>,
    /// Skill IDs selected in the prompt editor. These are materialized into
    /// executor instructions while the stored user prompt remains unchanged.
    pub selected_skill_ids: Vec<String>,
    /// Semantic context references selected with the prompt. These are stored
    /// separately from rendered prompt tags so Chro can traverse provenance.
    pub context_refs: Vec<TaskContextRefInput>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskMessageMode {
    #[default]
    Auto,
    /// Like Auto, but an explicitly configured agent must be honored.
    Automation,
    New,
}

#[derive(Debug, Clone)]
pub struct SendTaskMessageParams {
    pub task_id: Uuid,
    pub prompt: String,
    pub options: MessageOptions,
}

/// How a message is sent, apart from its text. A queued message keeps these
/// until it becomes a turn, so the default (plain text continuing the
/// session) serializes to nothing worth storing.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MessageOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_location: Option<ExecutionLocation>,
    pub mode: TaskMessageMode,
    pub executor_profile_id: Option<ExecutorProfileId>,
    pub image_ids: Option<Vec<Uuid>>,
    pub use_worktree: Option<bool>,
    pub target_branch: Option<String>,
    pub selected_skill_ids: Vec<String>,
    pub context_refs: Vec<TaskContextRefInput>,
}

impl SendTaskMessageParams {
    /// A plain text message continuing the session the way the app would.
    pub fn text(task_id: Uuid, prompt: String) -> Self {
        Self {
            task_id,
            prompt,
            options: MessageOptions::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TaskMessageStart {
    pub execution: ExecutionSessionStart,
    pub continued_existing_run: bool,
    pub previous_task_run_id: Option<Uuid>,
}

pub struct TaskService<'a> {
    // Nonempty only on the service scoped to one delegation wake.
    wake_reports: Vec<Uuid>,
    runtime: &'a LocalRuntime,
    pool: &'a Pool<Sqlite>,
}

impl<'a> TaskService<'a> {
    pub fn new(runtime: &'a LocalRuntime) -> Self {
        Self {
            runtime,
            pool: runtime.db().pool(),
            wake_reports: Vec::new(),
        }
    }

    pub fn runtime(&self) -> &'a LocalRuntime {
        self.runtime
    }

    pub fn pool(&self) -> &'a Pool<Sqlite> {
        self.pool
    }

    async fn validate_context_refs_for_project(
        &self,
        project_id: Uuid,
        refs: &[TaskContextRefInput],
    ) -> Result<(), RuntimeError> {
        for context_ref in refs {
            if let Some(target_task_id) = context_ref.target_task_id {
                let target = TaskRecord::get(self.pool(), target_task_id).await?;
                if target.project_id != project_id {
                    return Err(RuntimeError::BadRequest(
                        "context ref target task does not belong to the project",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Resolve `kind = "session"` refs into digests for prompt materialization.
    /// Best-effort: any per-ref failure degrades that digest to header-only and
    /// must never block starting the run.
    async fn collect_session_context_digests(
        &self,
        context_refs: &[TaskContextRefInput],
    ) -> Vec<SessionContextDigest> {
        let mut seen: HashSet<Uuid> = HashSet::new();
        let mut digests = Vec::new();
        for context_ref in context_refs {
            if context_ref.kind != "session" {
                continue;
            }
            let Some(target_task_id) = context_ref.target_task_id else {
                continue;
            };
            if !seen.insert(target_task_id) {
                continue;
            }
            digests.push(
                self.session_context_digest(target_task_id, context_ref.branch.clone())
                    .await,
            );
        }
        digests
    }

    async fn session_context_digest(
        &self,
        target_task_id: Uuid,
        ref_branch: Option<String>,
    ) -> SessionContextDigest {
        let mut digest = SessionContextDigest {
            task_id: target_task_id.to_string(),
            title: format!("Task {target_task_id}"),
            branch: ref_branch,
            ..Default::default()
        };

        match TaskRecord::get(self.pool(), target_task_id).await {
            Ok(task) => digest.title = task.title,
            Err(err) => {
                warn!(
                    target_task_id = %target_task_id,
                    error = %err,
                    "session context ref target task not found; emitting pointer-only digest"
                );
                return digest;
            }
        }

        match TaskRun::list_by_task_id(self.pool(), target_task_id).await {
            Ok(runs) => {
                if let Some(latest) = runs.first() {
                    digest.status = Some(run_status_label(latest.status).to_string());
                    if digest.branch.is_none() {
                        digest.branch = latest.branch_name.clone();
                    }
                }
            }
            Err(err) => warn!(
                target_task_id = %target_task_id,
                error = %err,
                "failed to load runs for session context digest"
            ),
        }

        match self.runtime().task_last_exchange(target_task_id).await {
            Ok(exchange) => {
                digest.last_user = exchange.user;
                digest.last_assistant = exchange.assistant;
            }
            Err(err) => warn!(
                target_task_id = %target_task_id,
                error = %err,
                "failed to load last exchange for session context digest"
            ),
        }

        digest
    }

    pub async fn create_task(
        &self,
        project_id: Uuid,
        title: Option<String>,
        description: Option<String>,
        prompt: Option<String>,
        context_refs: Vec<TaskContextRefInput>,
    ) -> Result<TaskRecord, RuntimeError> {
        let prompt = normalize_optional_text(prompt);
        let title = normalize_optional_text(title)
            .or_else(|| prompt.as_deref().map(infer_task_title))
            .ok_or(RuntimeError::BadRequest("title or prompt is required"))?;
        let description = normalize_optional_text(description)
            .or_else(|| prompt.as_deref().and_then(infer_task_description));
        self.validate_context_refs_for_project(project_id, &context_refs)
            .await?;
        let mut task = TaskRecord::new_with_prompt(project_id, title, description, prompt);
        task.home_dir = home_dir_from_refs(&context_refs);
        task.insert(self.pool()).await?;
        if !context_refs.is_empty() {
            TaskContextRef::replace_for_task_scope(self.pool(), task.id, None, None, &context_refs)
                .await?;
        }
        self.runtime().events().task_created(task.id).await;
        Ok(task)
    }

    /// Branch a session at an anchor run into a new task.
    ///
    /// Fork is a lifecycle operation, not one of the inter-session verbs: it
    /// delivers no payload and wakes nobody. Only its provenance lands on the
    /// relation graph, as a single `fork` edge.
    ///
    /// The new task is created idle. Whoever forked writes the first turn; the
    /// executor's own duplication (`--fork-session` / rollout copy) happens then,
    /// driven by `fork_source` on the session row.
    pub async fn fork_task(
        &self,
        anchor_run_id: Uuid,
        workspace: ForkWorkspace,
    ) -> Result<ForkOutcome, RuntimeError> {
        let anchor_run = TaskRun::get(self.pool(), anchor_run_id).await?;
        let source_task = TaskRecord::get(self.pool(), anchor_run.task_id).await?;
        let project = ProjectRecord::get(self.pool(), source_task.project_id).await?;

        if matches!(anchor_run.status, RunStatus::Running | RunStatus::Pending) {
            return Err(RuntimeError::BadRequest(
                "cannot fork a run that is still executing",
            ));
        }

        // A new worktree needs a commit to branch from, and a git repo to put it
        // in. General chats and non-git projects have neither: they fork the
        // conversation and keep sharing the directory.
        let repo_path = PathBuf::from(&project.git_repo_path);
        let is_git = self.runtime().git().is_repository(&repo_path);
        let workspace = match workspace {
            ForkWorkspace::NewWorktree if !is_git => {
                return Err(RuntimeError::BadRequest(
                    "a git repository is required to continue in a new worktree",
                ))
            }
            other => other,
        };

        // Resolve the code anchor: the exact state the source ended on. The run
        // ledger (after→before) is the durable record; the source branch tip is
        // the same state by another name, covering runs whose ledger predates
        // boundary recording. Whichever still resolves is a real commit that
        // survives the source's worktree being reclaimed — never HEAD, which is
        // the project's default branch (main) and has nothing to do with this
        // session.
        let anchor_commit: Option<String> = if is_git {
            [
                anchor_run.after_head_commit.clone(),
                anchor_run.before_head_commit.clone(),
                anchor_run.branch_name.clone(),
                source_task.branch.clone(),
            ]
            .into_iter()
            .flatten()
            .find_map(|rev| self.runtime().git().resolve_commit_sha(&repo_path, &rev))
        } else {
            None
        };

        // A git session whose anchor no longer resolves (worktree reclaimed and
        // no commit or branch survived) has no honest point to continue from.
        // Refuse rather than silently branching from main.
        if is_git && anchor_commit.is_none() {
            return Err(RuntimeError::BadRequest(
                "this session's checkpoint is gone (its branch and commits were reclaimed); it can no longer be continued",
            ));
        }

        let mode = self.resolve_fork_mode(&anchor_run).await;
        let title = fork_title(&source_task.title);
        let mut task = TaskRecord::new_with_prompt(source_task.project_id, title, None, None);
        task.home_dir = source_task.home_dir.clone();
        task.insert(self.pool()).await?;

        // "Same" keeps working in the source's live worktree only while it
        // actually exists; the reclaimed case falls through to cutting a fresh
        // worktree from the anchor, so a fork never runs in the project root.
        let reuse_dir = matches!(workspace, ForkWorkspace::Same)
            .then(|| source_task.worktree_path.clone())
            .flatten()
            .filter(|path| Path::new(path).is_dir());

        // Provision the fork's workspace now, so its first turn adopts it
        // instead of cutting a fresh worktree from the target branch (which
        // would silently discard the anchor).
        match reuse_dir {
            Some(shared_dir) if is_git => {
                // Continue in the source's own worktree, on its branch.
                TaskRecord::update_worktree_state(
                    self.pool(),
                    task.id,
                    Some(shared_dir),
                    false,
                    true,
                )
                .await?;
                TaskRecord::update_branch(self.pool(), task.id, source_task.branch.clone()).await?;
            }
            _ if is_git => {
                // NewWorktree, or a Same whose worktree is gone: cut a fresh
                // worktree from the resolved anchor commit.
                let anchor_commit = anchor_commit
                    .as_deref()
                    .expect("anchor_commit is Some for git forks (refused above otherwise)");
                let branch_name = generate_attempt_branch_name(&task.title, &task.id.to_string());
                let handle = self
                    .runtime()
                    .worktree()
                    .ensure_worktree(
                        &repo_path,
                        EnsureOptions::new(&branch_name)
                            .with_owner(task.id)
                            .with_base_branch(anchor_commit)
                            .create_branch(),
                    )
                    .await?;
                TaskRecord::update_worktree_state(
                    self.pool(),
                    task.id,
                    Some(handle.path.to_string_lossy().into_owned()),
                    false,
                    true,
                )
                .await?;
                TaskRecord::update_branch(self.pool(), task.id, Some(branch_name)).await?;
            }
            _ => {
                // Non-git / General scratch: no branch to diverge, no main to
                // fly off to. Share the source's directory (or the project root
                // when it has none).
                let shared_dir = source_task
                    .worktree_path
                    .clone()
                    .filter(|path| Path::new(path).is_dir())
                    .unwrap_or_else(|| project.git_repo_path.clone());
                TaskRecord::update_worktree_state(
                    self.pool(),
                    task.id,
                    Some(shared_dir),
                    false,
                    true,
                )
                .await?;
                TaskRecord::update_branch(self.pool(), task.id, source_task.branch.clone()).await?;
            }
        }

        let anchor = ForkAnchor {
            run_id: anchor_run.id,
            message_uuid: None,
            // The resolved anchor for git forks (survives worktree deletion);
            // None for non-git/scratch, which have no commit.
            commit: anchor_commit.clone(),
        };
        let source_session_id: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM task_sessions WHERE task_run_id = ? ORDER BY updated_at DESC LIMIT 1",
        )
        .bind(anchor_run.id)
        .fetch_optional(self.pool())
        .await?;

        let mut refs = vec![TaskContextRefInput::fork(
            source_task.id,
            source_session_id,
            mode,
            anchor,
            Some(source_task.title.clone()),
        )];
        // Carry the source's read context forward: a fork continues the same
        // work, so the files and sessions it was told to look at still apply.
        refs.extend(
            TaskContextRef::list_by_task_id(self.pool(), source_task.id)
                .await?
                .into_iter()
                .filter(|existing| !db::models::is_broker_authored_kind(&existing.kind))
                .map(|existing| TaskContextRefInput {
                    kind: existing.kind,
                    target_task_id: existing.target_task_id,
                    target_session_id: existing.target_session_id,
                    path: existing.path,
                    branch: existing.branch,
                    mode: Some(existing.mode),
                    label: existing.label,
                    metadata_json: existing.metadata_json,
                }),
        );

        for (index, input) in refs.iter().enumerate() {
            TaskContextRef::insert_for_task(self.pool(), task.id, None, None, input, index as i32)
                .await?;
        }

        info!(
            task_id = %task.id,
            source_task_id = %source_task.id,
            anchor_run_id = %anchor_run.id,
            mode = mode.as_str(),
            workspace = ?workspace,
            "forked session"
        );
        self.runtime().events().task_created(task.id).await;

        Ok(ForkOutcome { task, mode })
    }

    /// Fork a task from its most recent finished run.
    ///
    /// The session-list entry point has no anchor to offer, so "latest" is the
    /// only sensible one; picking an earlier point is what the conversation
    /// entry point is for.
    pub async fn fork_task_latest(
        &self,
        task_id: Uuid,
        workspace: ForkWorkspace,
    ) -> Result<ForkOutcome, RuntimeError> {
        let anchor_run_id: Uuid = sqlx::query_scalar(
            "SELECT id FROM task_runs \
             WHERE task_id = ? AND status NOT IN ('running', 'pending') \
             ORDER BY created_at DESC LIMIT 1",
        )
        .bind(task_id)
        .fetch_optional(self.pool())
        .await?
        .ok_or(RuntimeError::BadRequest(
            "this session has no finished run to continue from",
        ))?;
        self.fork_task(anchor_run_id, workspace).await
    }

    /// How a forked task should pick up its source on its first turn.
    ///
    /// Returns None once the task has run at least once (the branch already
    /// exists, so later turns resume normally) or when the task was not forked.
    async fn resolve_fork_start(
        &self,
        task: &TaskRecord,
        executor: &ExecutorProfileId,
    ) -> Option<ForkStart> {
        let already_ran: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM task_runs WHERE task_id = ?")
                .bind(task.id)
                .fetch_one(self.pool())
                .await
                .unwrap_or(1);
        if already_ran > 1 {
            return None;
        }

        let edge = TaskContextRef::list_by_task_id(self.pool(), task.id)
            .await
            .ok()?
            .into_iter()
            .find(|r| r.kind == "fork")?;
        let anchor: ForkAnchor = serde_json::from_str(edge.metadata_json.as_deref()?).ok()?;
        let anchor_run = TaskRun::get(self.pool(), anchor.run_id).await.ok()?;
        // Whatever happens below, the source's work must reach the new session:
        // falling back to a digest is a downgrade, never a fresh start.
        let digest = ForkStart::Digest {
            source_task_id: anchor_run.task_id,
        };

        if edge.mode != ForkMode::Native.as_str() {
            return Some(digest);
        }

        // Resume ids are executor-specific: a claude session id means nothing to
        // codex, which would reject it as an unknown thread. Switching executor
        // on the fork's first turn is a legitimate thing to do, so it degrades to
        // a digest handoff rather than failing.
        if !run_targets_executor(&anchor_run, executor) {
            info!(
                task_id = %task.id,
                anchor_run_id = %anchor.run_id,
                executor = %executor.executor,
                "fork switched executor; carrying a digest instead of duplicating the session"
            );
            return Some(digest);
        }

        // A fork recorded as native before its executor was known not to
        // fork still has to start: it degrades like any other.
        if !run_forks_natively(&anchor_run) {
            return Some(digest);
        }

        match self
            .resolve_resume_session_id_for_follow_up(&anchor_run)
            .await
        {
            Ok(Some(resume_session_id)) => Some(ForkStart::Native { resume_session_id }),
            Ok(None) => Some(digest),
            Err(err) => {
                warn!(
                    task_id = %task.id,
                    anchor_run_id = %anchor.run_id,
                    error = %err,
                    "fork source session could not be resolved; carrying a digest instead"
                );
                Some(digest)
            }
        }
    }

    /// Retitle a fork that has not run yet after the prompt it is about to
    /// run: "source (n)" says where it came from, the first prompt says where
    /// it is going. A fork renamed by hand, or one already started, keeps its
    /// title.
    async fn title_fork_from_first_prompt(
        &self,
        task: &mut TaskRecord,
        prompt: &str,
    ) -> Result<(), RuntimeError> {
        let Some(title) = prompt_title(prompt) else {
            return Ok(());
        };
        let Some(source_title) = TaskContextRef::list_by_task_id(self.pool(), task.id)
            .await?
            .into_iter()
            .find(|r| r.kind == "fork")
            .and_then(|edge| edge.label)
        else {
            return Ok(());
        };
        if TaskRecord::retitle_unstarted(self.pool(), task.id, &fork_title(&source_title), &title)
            .await?
        {
            task.title = title;
            self.runtime().events().task_changed(task.id).await;
        }
        Ok(())
    }

    /// Pick how the fork inherits its conversation.
    ///
    /// Duplicating a session whose last turn died on an API error or a
    /// malformed tool call carries the poison into the copy, so those degrade to
    /// a digest handoff instead.
    async fn resolve_fork_mode(&self, anchor_run: &TaskRun) -> ForkMode {
        if matches!(anchor_run.status, RunStatus::Failed) || !run_forks_natively(anchor_run) {
            return ForkMode::Digest;
        }
        match self
            .resolve_resume_session_id_for_follow_up(anchor_run)
            .await
        {
            Ok(Some(_)) => ForkMode::Native,
            Ok(None) => ForkMode::Digest,
            Err(err) => {
                warn!(
                    task_run_id = %anchor_run.id,
                    error = %err,
                    "failed to resolve session id for fork; falling back to digest"
                );
                ForkMode::Digest
            }
        }
    }

    /// Spawn a new session to carry a piece of another session's work.
    ///
    /// Delegation is the request half of the lifecycle-communication backbone:
    /// the delegating task rides into the child's boot prompt as a digest (the
    /// only guaranteed first delivery), a broker-authored `delegate` edge
    /// records the provenance, and the child starts running immediately. The
    /// response half is [`Self::settle_delegation_handoff`], which fires when a
    /// child run completes.
    ///
    /// `location` chooses where the child runs (this computer when `None`); a
    /// child on a remote host runs the host's agent with no worktree.
    pub async fn delegate_task(
        &self,
        source_task_id: Uuid,
        prompt: String,
        executor_profile_id: Option<ExecutorProfileId>,
        location: Option<ExecutionLocation>,
    ) -> Result<TaskRecord, RuntimeError> {
        self.delegate_with_workspace(source_task_id, prompt, executor_profile_id, location, None)
            .await
    }

    pub async fn delegate_with_workspace(
        &self,
        source_task_id: Uuid,
        prompt: String,
        mut executor_profile_id: Option<ExecutorProfileId>,
        location: Option<ExecutionLocation>,
        workspace: Option<DelegateWorkspace>,
    ) -> Result<TaskRecord, RuntimeError> {
        let prompt = normalize_optional_text(Some(prompt))
            .ok_or(RuntimeError::BadRequest("prompt is required"))?;
        if workspace.is_some() && location.unwrap_or_default() != ExecutionLocation::Computer {
            return Err(RuntimeError::BadRequest("shared delegation is local only"));
        }
        if let Some(ExecutionLocation::RemoteHost(host)) = location {
            // Refused before the child exists, not after.
            self.runtime().check_remote_host(host)?;
        }
        let source_task = TaskRecord::get(self.pool(), source_task_id).await?;
        let project = ProjectRecord::get(self.pool(), source_task.project_id).await?;

        let title = infer_task_title(&prompt);
        let description = infer_task_description(&prompt);
        let mut task = TaskRecord::new_with_prompt(
            source_task.project_id,
            title,
            description,
            Some(prompt.clone()),
        );
        let shared = if let Some(mode) = workspace {
            if SessionLocation::get(self.pool(), source_task.id)
                .await?
                .unwrap_or_default()
                != ExecutionLocation::Computer
            {
                return Err(RuntimeError::BadRequest(
                    "shared delegation needs a local parent",
                ));
            }
            let path = source_task
                .worktree_path
                .clone()
                .ok_or(RuntimeError::BadRequest(
                    "the parent has no live Git checkout",
                ))?;
            let git = self.runtime().git();
            let branch = git.get_current_branch(&path).map_err(|_| {
                RuntimeError::BadRequest("the parent needs a live Git checkout on a branch")
            })?;
            let shared = SharedWorkspace {
                path,
                branch,
                read_only: mode == DelegateWorkspace::Same,
            };
            shared.validate(git, &project, &source_task)?;
            if self.runtime().held_by_cloud_turn(Path::new(&shared.path)) {
                return Err(RuntimeError::SessionBusy);
            }
            if shared.read_only {
                let profile = executor_profile_id
                    .get_or_insert_with(|| ExecutorProfileId::new(BaseCodingAgent::Codex));
                shared.validate_agent(profile.executor)?;
            }
            task.worktree_path = Some(shared.path.clone());
            task.branch = source_task.branch.as_ref().map(|_| shared.branch.clone());
            task.home_dir = source_task.home_dir.clone();
            Some(shared)
        } else {
            None
        };
        let mut tx = db::begin_write(self.pool()).await?;
        task.insert(&mut *tx).await?;
        if let Some(shared) = &shared {
            sqlx::query("INSERT INTO shared_delegations (task_id, path, branch, read_only) VALUES (?, ?, ?, ?)")
                .bind(task.id)
                .bind(&shared.path)
                .bind(&shared.branch)
                .bind(shared.read_only)
                .execute(&mut *tx)
                .await?;
        }
        TaskContextRef::insert_with(
            &mut *tx,
            task.id,
            None,
            None,
            &TaskContextRefInput::delegate(source_task.id, Some(source_task.title.clone())),
            0,
        )
        .await?;
        tx.commit().await?;
        self.runtime().events().task_created(task.id).await;

        // The child branches from wherever the delegating task currently
        // works: its digest describes that state, so a worktree cut from the
        // project's default branch would contradict what the prompt says.
        let target_branch = self.checked_out_branch(&source_task);

        let start = self
            .start_execution_session(StartExecutionSessionParams {
                execution_location: location,
                prompt: Some(prompt),
                workspace_path: PathBuf::from(&project.git_repo_path),
                resume_session_id: None,
                force_new_attempt: Some(false),
                task_id: Some(task.id),
                create_task_id: None,
                executor_profile_id,
                image_ids: None,
                use_worktree: None,
                target_branch: target_branch.clone(),
                selected_skill_ids: Vec::new(),
                // Spawn-time push: the delegating session rides in as a
                // session ref so the shared digest materialization inlines it
                // into the boot prompt.
                context_refs: vec![TaskContextRefInput::session(source_task.id, target_branch)],
            })
            .await?;

        info!(
            task_id = %task.id,
            source_task_id = %source_task.id,
            task_run_id = %start.task_run.id,
            "delegated work to a new session"
        );

        Ok(TaskRecord::get(self.pool(), task.id).await?)
    }

    /// The branch a task's workspace has checked out right now. The recorded
    /// `branch` is only a fallback for a workspace that is gone: a session in
    /// the project checkout owns no branch, and older records name one that
    /// was never created.
    fn checked_out_branch(&self, task: &TaskRecord) -> Option<String> {
        task.worktree_path
            .as_deref()
            .and_then(|path| self.runtime().git().get_current_branch(path).ok())
            .or_else(|| task.branch.clone())
    }

    /// Close the delegation loop for a finished run: record the handoff on the
    /// delegating task, then run the barrier check.
    ///
    /// The broker calls this after every run completion (post auto-commit, so
    /// the packet can carry the commit). Runs of tasks that were never
    /// delegated settle nothing. Failures also own a report, so a later
    /// sibling cannot replay an old failure after a transfer.
    pub async fn settle_delegation_handoff(&self, run_id: Uuid) -> Result<(), RuntimeError> {
        if let Some(parent) = self.record_finished_run(run_id).await? {
            self.try_delegation_barrier_wake(&parent).await?;
        }
        Ok(())
    }

    async fn record_finished_run(&self, run_id: Uuid) -> Result<Option<TaskRecord>, RuntimeError> {
        let run = TaskRun::get(self.pool(), run_id).await?;
        let child = TaskRecord::get(self.pool(), run.task_id).await?;
        let Some(mut parent_id) = child.delegated_from_id else {
            return Ok(None);
        };
        if matches!(run.status, RunStatus::Completed | RunStatus::Failed) {
            let Some(destination) = self.record_handoff(&run, child.title).await? else {
                return Ok(None);
            };
            parent_id = destination;
        }
        Ok(TaskRecord::find_by_id(self.pool(), parent_id).await?)
    }

    /// Wake the delegating session once — when every task it delegated has
    /// reached a terminal state.
    ///
    /// One wake per barrier, not per child: the undelivered handoffs
    /// accumulate as edges and ship together in a single packet, which is then
    /// marked delivered. Skipped while the delegating session is mid-turn; the
    /// undelivered edges keep the results safe, and the next settlement (or
    /// barrier re-check) delivers them.
    pub(crate) async fn try_delegation_barrier_wake(
        &self,
        parent: &TaskRecord,
    ) -> Result<(), RuntimeError> {
        if parent.status == TaskStatus::Cancelled {
            return Ok(());
        }
        // Keep the packet read, turn admission and delivered marks together
        // even if a short wake finishes before another finalizer gets here.
        let lock = crate::session_turns::wake_lock(parent.id);
        let _guard = lock.lock().await;
        // A sibling can have a terminal row but still be auto-committing.
        // Snapshot unreported runs before reading packets. If a finalizer
        // races this check it takes this same lock and rechecks after us.
        if self.delegation_pending(parent.id).await? {
            return Ok(());
        }
        let undelivered: Vec<(TaskContextRef, HandoffInfo)> =
            TaskContextRef::list_by_task_id(self.pool(), parent.id)
                .await?
                .into_iter()
                .filter(|r| r.kind == "handoff")
                .filter_map(|r| {
                    let info: HandoffInfo =
                        serde_json::from_str(r.metadata_json.as_deref()?).ok()?;
                    (!info.delivered).then_some((r, info))
                })
                .collect();
        if undelivered.is_empty() {
            return Ok(());
        }

        // Cheap early exit; the authoritative check is the turn admission
        // below, which a concurrent sender cannot slip past.
        if self.turn_in_flight(parent.id).await? {
            info!(
                parent_task_id = %parent.id,
                pending_handoffs = undelivered.len(),
                "delegating session is mid-turn; barrier wake deferred"
            );
            return Ok(());
        }

        let mut packets = Vec::with_capacity(undelivered.len());
        for (edge, info) in &undelivered {
            // If the child is gone, keep its report separate from other
            // missing children rather than grouping by a reused title.
            let child = edge.target_task_id.unwrap_or(info.run_id);
            let child_title = edge.label.clone().unwrap_or_else(|| {
                edge.target_task_id
                    .map(|id| id.to_string())
                    .unwrap_or_else(|| "delegated task".to_string())
            });
            // A later turn might have already reported to a different parent.
            let run = TaskRun::find_by_id(self.pool(), info.run_id).await?;
            if run
                .as_ref()
                .is_some_and(|run| run.status == RunStatus::Failed)
            {
                packets.push((child, info.run_id, format!(
                    "Task \"{child_title}\" failed and produced no result. Inspect its session if its work is still needed.",
                )));
                continue;
            }
            let summary = match run.as_ref() {
                Some(run) if Some(run.task_id) == edge.target_task_id => {
                    self.runtime().final_reply(run).await.ok().flatten()
                }
                _ => None,
            };
            let workspace_path = run.and_then(|run| run.workspace_path);
            packets.push((
                child,
                info.run_id,
                build_handoff_packet(
                    &child_title,
                    self.delegated_workspace(child).await?,
                    info.branch.as_deref(),
                    workspace_path.as_deref(),
                    info.commit.as_deref(),
                    summary.as_deref(),
                ),
            ));
        }
        let wake_prompt = build_barrier_wake_prompt(packets);
        let wake = TaskService {
            wake_reports: undelivered.iter().map(|(edge, _)| edge.id).collect(),
            ..TaskService::new(self.runtime())
        };
        match wake.follow_up_by_task(parent.id, wake_prompt).await {
            Ok(_) => {}
            // Something else started a turn first; the parent's next settled
            // turn delivers these handoffs.
            Err(RuntimeError::SessionBusy) => {
                info!(
                    parent_task_id = %parent.id,
                    "delegating session became busy; barrier wake deferred"
                );
                return Ok(());
            }
            Err(err) => {
                warn!(
                    parent_task_id = %parent.id,
                    error = %err,
                    "delegation barrier wake failed; handoffs stay undelivered"
                );
                return Ok(());
            }
        }
        info!(
            parent_task_id = %parent.id,
            "delegation barrier met; woke the delegating session"
        );
        Ok(())
    }

    /// Early-wake half of the delegation loop: when a delegated child suspends
    /// on an approval, rouse the (sleeping) delegating parent so it can respond
    /// via `chro approval`. Without this a gated child never completes, the
    /// barrier never fires, and an unattended parent deadlocks.
    ///
    /// Best-effort: a run that is not a delegated child settles nothing. A
    /// mid-turn parent is left alone (it can see the pending approval via
    /// `chro approval list`); only a sleeping parent is woken. The busy guard
    /// then suppresses repeat wakes once the parent is roused, so N pending
    /// approvals do not produce N turns.
    pub async fn notify_delegation_approval_pending(
        &self,
        run_id: Uuid,
        approval_id: String,
        tool_name: String,
    ) -> Result<(), RuntimeError> {
        let run = TaskRun::get(self.pool(), run_id).await?;
        let child = TaskRecord::get(self.pool(), run.task_id).await?;
        let Some(edge) = TaskContextRef::list_by_task_id(self.pool(), child.id)
            .await?
            .into_iter()
            .find(|r| r.kind == "delegate")
        else {
            return Ok(());
        };
        let Some(parent_task_id) = edge.target_task_id else {
            return Ok(());
        };
        let parent = match TaskRecord::get(self.pool(), parent_task_id).await {
            Ok(parent) => parent,
            Err(err) => {
                warn!(
                    child_task_id = %child.id,
                    parent_task_id = %parent_task_id,
                    error = %err,
                    "delegating task is gone; dropping the approval-pending wake"
                );
                return Ok(());
            }
        };

        // Only rouse a sleeping parent. A mid-turn parent needs no wake — it
        // would see the pending approval on its next action anyway, and a
        // follow-up cannot be injected while it is busy.
        let prompt = build_approval_pending_wake_prompt(&child.title, &tool_name, &approval_id);
        match self.follow_up_by_task(parent.id, prompt).await {
            Ok(_) => {}
            Err(RuntimeError::SessionBusy) => {
                info!(
                    parent_task_id = %parent.id,
                    child_task_id = %child.id,
                    "delegating session is mid-turn; approval-pending wake deferred"
                );
                return Ok(());
            }
            Err(err) => return Err(err),
        }
        info!(
            parent_task_id = %parent.id,
            child_task_id = %child.id,
            %approval_id,
            "woke delegating session for a child's pending approval"
        );
        Ok(())
    }

    pub async fn reorder_tasks(&self, updates: &[(Uuid, i32)]) -> Result<(), RuntimeError> {
        TaskRecord::reorder(self.pool(), updates).await?;
        for (task_id, _) in updates {
            self.runtime().events().task_changed(*task_id).await;
        }
        Ok(())
    }

    /// The worktrees that go with the session: those only it uses and chro
    /// created. A session that ran in the project folder records that folder
    /// too, and it is not chro's to remove.
    async fn removable_worktrees(&self, task_id: Uuid) -> Result<Vec<String>, RuntimeError> {
        let mut paths = TaskRecord::exclusive_worktree_paths(self.pool(), task_id).await?;
        let manager = self.runtime().worktree();
        paths.retain(|path| manager.is_within_base_dir(Path::new(path)));
        Ok(paths)
    }

    /// What deleting the session would remove, for the confirmation dialog.
    /// `worktrees` is the list `delete_task` acts on, so the dialog never
    /// promises to keep or remove something the delete does not.
    pub async fn delete_plan(&self, task_id: Uuid) -> Result<SessionDeletePlan, RuntimeError> {
        let task = TaskRecord::get(self.pool(), task_id).await?;
        let worktrees = self.removable_worktrees(task_id).await?;
        let git = self.runtime().git().clone();
        let paths = worktrees.clone();
        let uncommitted_files =
            tokio::task::spawn_blocking(move || git.count_uncommitted_files(&paths).ok())
                .await
                .map_err(|e| RuntimeError::Other(anyhow::anyhow!("git status task failed: {e}")))?;
        Ok(SessionDeletePlan {
            branch: task.branch,
            worktrees,
            uncommitted_files,
        })
    }

    /// Delete the session: its conversation, run history and the worktrees
    /// only it uses. Branches stay, and so do the run log files and any
    /// worktree another session also works in.
    ///
    /// A run that cannot be stopped aborts the delete before anything is
    /// removed, so an agent is never left writing into a worktree that is
    /// being torn down. Removal reserves the worktree before deleting its
    /// owner rows; failures retain the session for a retry.
    pub async fn delete_task(&self, task_id: Uuid) -> Result<(), RuntimeError> {
        let task = TaskRecord::get(self.pool(), task_id).await?;
        let project = ProjectRecord::get(self.pool(), task.project_id).await?;
        let runs = TaskRun::list_by_task_id(self.pool(), task.id).await?;
        let worktree_paths = self.removable_worktrees(task.id).await?;

        // Every run's process is gone before anything is removed.
        for run in &runs {
            if matches!(run.status, RunStatus::Running | RunStatus::Pending) {
                self.runtime().stop_run(run.id).await?.await;
            }
        }

        // Reserve and remove while the owner still exists. Both authorities
        // recheck concurrent users; only this explicit delete follows the
        // user's reviewed delete plan and permits discarding dirty files.
        for path in worktree_paths {
            self.runtime()
                .worktree()
                .cleanup_confirmed_worktree(
                    Path::new(&path),
                    Path::new(&project.git_repo_path),
                    task.id,
                )
                .await?;
        }
        TaskRecord::delete(self.pool(), task.id).await?;
        self.runtime()
            .events()
            .task_removed(task.id, task.project_id);

        for run in &runs {
            self.runtime().release_task_run(run.id).await;
        }

        if let Err(err) = self.runtime().image().delete_orphaned_images().await {
            warn!(
                task_id = %task.id,
                error = ?err,
                "failed to cleanup orphaned images after task delete",
            );
        }

        Ok(())
    }

    /// Set the session's status. `cancelled` is the archive, so it also has
    /// the runtime stop what the session's agents left running.
    pub async fn update_task_status(
        &self,
        task_id: Uuid,
        status: TaskStatus,
    ) -> Result<TaskRecord, RuntimeError> {
        if status == TaskStatus::Cancelled {
            return self.archive_task(task_id, ArchiveReason::Manual).await;
        }
        TaskRecord::update_status(self.pool(), task_id, status).await?;
        self.runtime().events().task_changed(task_id).await;
        let task = TaskRecord::get(self.pool(), task_id).await?;
        Ok(task)
    }

    /// Archive the session, recording why, and have the runtime stop what its
    /// agents left running.
    pub async fn archive_task(
        &self,
        task_id: Uuid,
        reason: ArchiveReason,
    ) -> Result<TaskRecord, RuntimeError> {
        TaskRecord::archive(self.pool(), task_id, reason).await?;
        self.runtime().events().task_changed(task_id).await;
        self.runtime().session_archived(task_id);
        let task = TaskRecord::get(self.pool(), task_id).await?;
        Ok(task)
    }

    pub async fn update_task_title(
        &self,
        task_id: Uuid,
        title: String,
    ) -> Result<TaskRecord, RuntimeError> {
        let existing = TaskRecord::get(self.pool(), task_id).await?;
        let prompt = if existing.prompt_matches_legacy() {
            let mut updated = existing.clone();
            updated.title = title.clone();
            updated.legacy_prompt()
        } else {
            None
        };
        TaskRecord::update_title(self.pool(), task_id, title, prompt).await?;
        self.runtime().events().task_changed(task_id).await;
        let task = TaskRecord::get(self.pool(), task_id).await?;
        Ok(task)
    }

    pub async fn update_task_run_git(
        &self,
        run_id: Uuid,
        branch: Option<String>,
        target_branch: Option<String>,
        container_ref: Option<String>,
        workspace_path: Option<String>,
    ) -> Result<TaskRun, RuntimeError> {
        sqlx::query(
            "UPDATE task_runs SET branch_name = COALESCE(?, branch_name), target_branch = COALESCE(?, target_branch), container_ref = COALESCE(?, container_ref), workspace_path = COALESCE(?, workspace_path), worktree_deleted = CASE WHEN ? IS NOT NULL THEN 0 ELSE worktree_deleted END, updated_at = ? WHERE id = ?",
        )
        .bind(branch.clone())
        .bind(target_branch.clone())
        .bind(container_ref.clone())
        .bind(workspace_path.clone())
        .bind(container_ref.clone())
        .bind(Utc::now())
        .bind(run_id)
        .execute(self.pool())
        .await?;

        let run = TaskRun::get(self.pool(), run_id).await?;
        TaskRecord::update_worktree_state(
            self.pool(),
            run.task_id,
            run.workspace_path.clone(),
            run.worktree_deleted,
            true,
        )
        .await?;
        TaskRecord::update_branch(self.pool(), run.task_id, run.branch_name.clone()).await?;
        self.runtime().events().run_changed(run.id).await;
        self.runtime().events().task_changed(run.task_id).await;
        Ok(run)
    }

    pub async fn list_task_runs(&self, task_id: Uuid) -> Result<Vec<TaskRun>, RuntimeError> {
        let runs = TaskRun::list_by_task_id(self.pool(), task_id).await?;
        Ok(runs)
    }

    pub async fn latest_active_run(
        &self,
        project_id: Uuid,
    ) -> Result<TaskRunWithTask, RuntimeError> {
        let run = TaskRun::latest_for_project(self.pool(), project_id)
            .await?
            .ok_or(RuntimeError::NotFound("active run not found"))?;
        let task = TaskRecord::get(self.pool(), run.task_id).await?;
        Ok(TaskRunWithTask { run, task })
    }

    pub async fn fetch_run_task_project(
        &self,
        run_id: Uuid,
    ) -> Result<TaskRunTaskProject, RuntimeError> {
        let run = TaskRun::get(self.pool(), run_id).await?;
        let task = TaskRecord::get(self.pool(), run.task_id).await?;
        let project = ProjectRecord::get(self.pool(), task.project_id).await?;
        Ok(TaskRunTaskProject { run, task, project })
    }

    /// Start a turn from an execution request.
    ///
    /// A request that names an existing session (its task, or an agent
    /// session one of its runs recorded) is a message to that session and
    /// goes through the session's turn admission like any other: it starts
    /// only when the session is idle with nothing queued. Only a request for
    /// a brand-new session opens one directly.
    pub async fn start_execution_session(
        &self,
        params: StartExecutionSessionParams,
    ) -> Result<ExecutionSessionStart, RuntimeError> {
        if params.task_id.is_some() && params.create_task_id.is_some() {
            return Err(RuntimeError::BadRequest(
                "cannot specify both task_id and create_task_id",
            ));
        }
        let resumed_task = match (&params.resume_session_id, params.force_new_attempt) {
            (Some(session_id), force) if force != Some(true) => {
                match TaskSession::latest_run_id_by_external_session(self.pool(), session_id)
                    .await?
                {
                    Some(run_id) => Some(TaskRun::get(self.pool(), run_id).await?.task_id),
                    None => None,
                }
            }
            _ => None,
        };
        let Some(task_id) = resumed_task.or(params.task_id) else {
            return self.open_session(params).await;
        };
        let task = TaskRecord::get(self.pool(), task_id).await?;
        let prompt = params
            .prompt
            .clone()
            .filter(|prompt| !prompt.trim().is_empty())
            .unwrap_or_else(|| task.to_prompt());
        let mode = if params.force_new_attempt == Some(true) {
            TaskMessageMode::New
        } else {
            TaskMessageMode::Auto
        };
        let start = self
            .send_task_message(SendTaskMessageParams {
                task_id,
                prompt,
                options: MessageOptions {
                    execution_location: params.execution_location,
                    mode,
                    executor_profile_id: params.executor_profile_id,
                    image_ids: params.image_ids,
                    use_worktree: params.use_worktree,
                    target_branch: params.target_branch,
                    selected_skill_ids: params.selected_skill_ids,
                    context_refs: params.context_refs,
                },
            })
            .await?;
        Ok(start.execution)
    }

    /// Open a session turn: a new task's first, or a new run of an existing
    /// task (the turn admission calls this holding the session's lock). The
    /// run is provisioned and registered pending, then handed to the
    /// runtime, whose supervisor owns its lifecycle from there.
    async fn open_session(
        &self,
        params: StartExecutionSessionParams,
    ) -> Result<ExecutionSessionStart, RuntimeError> {
        let StartExecutionSessionParams {
            execution_location,
            prompt,
            workspace_path,
            resume_session_id,
            force_new_attempt: _,
            task_id,
            create_task_id,
            executor_profile_id,
            image_ids,
            use_worktree,
            target_branch,
            selected_skill_ids,
            context_refs,
        } = params;

        info!(
            prompt = prompt.as_deref().unwrap_or_default(),
            workspace_path = %workspace_path.display(),
            resume_session_id = ?resume_session_id,
            task_id = ?task_id,
            "[TaskService::open_session] received request"
        );
        let provided_prompt = prompt.as_ref().and_then(|value| {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(value.clone())
            }
        });

        if provided_prompt.is_none() && task_id.is_none() {
            return Err(RuntimeError::BadRequest("prompt is required"));
        }

        if !workspace_path.exists() {
            return Err(RuntimeError::BadRequest("workspace path is invalid"));
        }

        let (is_git_repository, is_head_unborn) = {
            let git = self.runtime().git().clone();
            let path = workspace_path.clone();
            tokio::task::spawn_blocking(move || {
                let is_repository = git.is_repository(&path);
                let unborn = is_repository && git.is_head_unborn(&path)?;
                Ok::<_, git::GitServiceError>((is_repository, unborn))
            })
            .await
            .map_err(|e| {
                RuntimeError::Other(anyhow::anyhow!("git is-repository task failed: {e}"))
            })??
        };
        match execution_location {
            Some(ExecutionLocation::Cloud)
                if !is_git_repository || image_ids.as_ref().is_some_and(|ids| !ids.is_empty()) =>
            {
                return Err(RuntimeError::BadRequest(
                    "Cloud requires a Git repository; image attachments are not supported yet",
                ));
            }
            Some(ExecutionLocation::RemoteHost(host)) => {
                self.runtime().check_remote_host(host)?;
                if image_ids.as_ref().is_some_and(|ids| !ids.is_empty()) {
                    return Err(RuntimeError::BadRequest(
                        "Image attachments are not supported on a remote host yet",
                    ));
                }
            }
            _ => {}
        }
        let stored_location = match task_id {
            Some(id) => SessionLocation::get(self.pool(), id).await?,
            None => None,
        };
        if stored_location
            .zip(execution_location)
            .is_some_and(|(old, new)| old != new)
        {
            return Err(RuntimeError::BadRequest(
                "execution location cannot change after a session starts",
            ));
        }
        let location = stored_location.or(execution_location).unwrap_or_default();
        let on_remote_host = location.remote_host().is_some();
        let executor_profile = match executor_profile_id {
            // A remote host runs its own agent, and decides its model.
            Some(profile) if on_remote_host && profile.executor != BaseCodingAgent::Hermes => {
                return Err(RuntimeError::BadRequest(
                    "A remote host runs its Hermes agent; choose Hermes or leave the agent unset",
                ));
            }
            Some(profile) => profile,
            None if on_remote_host => ExecutorProfileId::new(BaseCodingAgent::Hermes),
            None => {
                let config = self.runtime().config().read().await;
                config.executor_profile.clone()
            }
        };
        let stored_executor = executor_profile.clone();
        if location == ExecutionLocation::Cloud {
            if !executor_profile.executor.runs_in_cloud() {
                return Err(RuntimeError::BadRequest(
                    "This agent runs only on this computer, not in Cloud",
                ));
            }
            if let Some(id) = task_id {
                self.ensure_no_cloud_result_waiting(id).await?;
            }
        }
        let use_worktree = resolve_use_worktree_mode(
            is_git_repository,
            match location {
                ExecutionLocation::Cloud => Some(true),
                // A remote host's turns run there: no worktree, branch or diff.
                ExecutionLocation::RemoteHost(_) => Some(false),
                ExecutionLocation::Computer => use_worktree,
            },
        );
        let tracks_git = is_git_repository && !on_remote_host;
        if use_worktree && is_head_unborn {
            return Err(git::GitServiceError::UnbornHead.into());
        }

        let repo_path = workspace_path.clone();
        let repo_path_str = repo_path.to_string_lossy().into_owned();
        let project = self.runtime.ensure_project(&repo_path_str, None).await?;
        // A general-purpose ("scratch") chat runs under a chats root rather
        // than a real repo: its hidden "General" project is recorded in the
        // general-project registry, and each chat is isolated in its own
        // per-task subfolder.
        let is_scratch_chat = ProjectRecord::general_project_ids(self.pool())
            .await?
            .contains(&project.id);
        self.validate_context_refs_for_project(project.id, &context_refs)
            .await?;

        let requested_task = if let Some(task_id) = task_id {
            let task = TaskRecord::get(self.pool(), task_id).await?;
            if task.project_id != project.id {
                return Err(RuntimeError::BadRequest(
                    "task does not belong to the workspace",
                ));
            }
            Some(task)
        } else {
            None
        };

        let shared = match &requested_task {
            Some(task) => SharedWorkspace::load(self.pool(), task.id).await?,
            None => None,
        };
        if let (Some(shared), Some(task)) = (&shared, &requested_task) {
            shared.validate(self.runtime().git(), &project, task)?;
            shared.validate_agent(executor_profile.executor)?;
            if location != ExecutionLocation::Computer
                || image_ids.as_ref().is_some_and(|v| !v.is_empty())
            {
                return Err(RuntimeError::BadRequest(
                    "shared delegates require local turns without image attachments",
                ));
            }
        }

        let (task, run) = if let Some(mut task) = requested_task {
            if let Some(prompt) = provided_prompt.as_deref() {
                self.title_fork_from_first_prompt(&mut task, prompt).await?;
            }
            let mut run =
                TaskRun::new_local(task.id, Some(run_reason(&self.wake_reports, "codingagent")));
            run.executor = Some(stored_executor.clone());
            (task, run)
        } else {
            if let Some(create_task_id) = create_task_id {
                if TaskRecord::find_by_id(self.pool(), create_task_id)
                    .await?
                    .is_some()
                {
                    return Err(RuntimeError::BadRequest("task already exists"));
                }
            }
            let prompt_text = provided_prompt.clone().unwrap_or_default();
            let title = infer_task_title(&prompt_text);
            let description = infer_task_description(&prompt_text);
            let mut task =
                TaskRecord::new_with_prompt(project.id, title, description, Some(prompt_text));
            if let Some(create_task_id) = create_task_id {
                task.id = create_task_id;
            }
            task.home_dir = home_dir_from_refs(&context_refs);
            task.insert(self.pool()).await?;
            self.runtime().events().task_created(task.id).await;
            let mut run =
                TaskRun::new_local(task.id, Some(run_reason(&self.wake_reports, "codingagent")));
            run.executor = Some(stored_executor.clone());
            (task, run)
        };

        SessionLocation::choose(self.pool(), task.id, location).await?;

        // Cache the agent this task ran with so the session tab can show its
        // logo. Stored as the bare agent kind ("CLAUDE_CODE" / "CODEX").
        TaskRecord::set_last_executor(self.pool(), task.id, &executor_profile.executor.to_string())
            .await?;

        self.insert_live_run(&run).await?;

        // Everything past this point provisions a run row that already exists
        // (worktree creation, session insert, executor spawn). If any step
        // fails, the run must still reach a terminal state: a run left Pending
        // here is a zombie session with no executor, no logs, and an
        // in-progress task that survives restarts.
        let run_id = run.id;
        let provision: Result<ExecutionSessionStart, RuntimeError> = async {
        let execution_prompt = provided_prompt.unwrap_or_else(|| task.to_prompt());
        if execution_prompt.trim().is_empty() {
            return Err(RuntimeError::BadRequest("prompt is required"));
        }
        if let Some(ids) = image_ids.as_ref().filter(|items| !items.is_empty()) {
            if let Err(err) = self
                .runtime()
                .image()
                .link_images_to_task(task.id, ids)
                .await
            {
                warn!(
                    task_id = %task.id,
                    error = %err,
                    "failed to link uploaded images to task"
                );
            }
        }

        // Only a worktree run owns a branch. A run in the project checkout works
        // on whatever that checkout has checked out, so it records none rather
        // than a generated name that is never created.
        let (branch_name, target_branch, is_new_branch) = if tracks_git && use_worktree {
            let resolved_target_branch = if let Some(specified) = target_branch {
                Some(specified)
            } else {
                Some(
                    self.runtime()
                        .git()
                        .get_current_branch(&repo_path)
                        .unwrap_or_else(|_| "main".to_string()),
                )
            };

            let resolved_branch_name = run
                .branch_name
                .clone()
                .or_else(|| task.branch.clone())
                .or_else(|| {
                    Some(generate_attempt_branch_name(
                        &task.title,
                        &run.id.to_string(),
                    ))
                });

            let is_new_branch = run.branch_name.is_none();
            (resolved_branch_name, resolved_target_branch, is_new_branch)
        } else {
            (None, None, false)
        };

        // A task can arrive here with its workspace already provisioned: a fork
        // prepares the directory (and branch) at fork time so the anchor
        // survives. Adopt it instead of cutting a fresh worktree from the
        // target branch.
        let adopted_workspace = task
            .worktree_path
            .clone()
            .filter(|_| run.branch_name.is_none())
            .filter(|path| {
                let usable = self.runtime().git().is_repository(path);
                if !usable && Path::new(path).exists() {
                    warn!(
                        task_id = %task.id,
                        workspace = %path,
                        "task workspace is no longer a git worktree; re-provisioning"
                    );
                }
                usable
            });

        // The adopted workspace comes with the task's own branch (the fork
        // branch, or the shared source branch): the generated attempt branch
        // must not leak into the run row or clobber `task.branch`.
        let branch_name = if adopted_workspace.is_some() {
            task.branch.clone()
        } else {
            branch_name
        };

        // A borrowed branch has no independent merge/rebase target. Never
        // silently provision a different checkout if the source disappeared.
        let target_branch = if shared.is_some() { None } else { target_branch };
        let (worktree_path, container_ref) = if let Some(shared) = &shared {
            (PathBuf::from(&shared.path), shared.path.clone())
        } else if let Some(adopted) = adopted_workspace {
            info!(
                task_id = %task.id,
                workspace = %adopted,
                "adopting the task's pre-provisioned workspace"
            );
            (PathBuf::from(&adopted), adopted)
        } else if use_worktree {
            let branch_name = branch_name.as_deref().ok_or(RuntimeError::BadRequest(
                "branch name is required for worktree execution",
            ))?;
            let target_branch = target_branch.as_deref().ok_or(RuntimeError::BadRequest(
                "target branch is required for worktree execution",
            ))?;
            let mut ensure_options =
                EnsureOptions::new(branch_name).with_owner(task.id).with_base_branch(target_branch);
            if is_new_branch {
                ensure_options = ensure_options.create_branch();
            }

            let worktree_handle = self
                .runtime()
                .worktree()
                .ensure_worktree(&repo_path, ensure_options)
                .await?;
            let path = worktree_handle.path.clone();
            let container = path.to_string_lossy().to_string();
            (path, container)
        } else if is_scratch_chat {
            // Isolate each scratch chat in its own per-task subfolder so chats
            // never collide on disk, while all of them stay under the single
            // hidden "General" project keyed on the chats root.
            let path = scratch_chat_dir(&workspace_path, &task.title, &task.id.to_string());
            std::fs::create_dir_all(&path).map_err(|e| {
                RuntimeError::Other(anyhow::anyhow!("failed to create scratch chat dir: {e}"))
            })?;
            let container = path.to_string_lossy().to_string();
            (path, container)
        } else {
            let path = workspace_path.clone();
            let container = path.to_string_lossy().to_string();
            (path, container)
        };

        // Resolve how a forked task's first turn picks up its source before the
        // prompt is built: a digest handoff has to be inlined into that prompt,
        // and that only works if it is decided here rather than after the prompt
        // is already assembled.
        let opens_session = resume_session_id.is_none();
        let (resume_session_id, fork_session, fork_context_refs) = match resume_session_id {
            Some(existing) => (Some(existing), false, Vec::new()),
            None => match self.resolve_fork_start(&task, &executor_profile).await {
                Some(ForkStart::Native { resume_session_id }) => {
                    (Some(resume_session_id), true, Vec::new())
                }
                // Carry the source in as a session ref so the shared digest
                // materialization inlines it, exactly like an attached session.
                Some(ForkStart::Digest { source_task_id }) => (
                    None,
                    false,
                    vec![TaskContextRefInput::session(source_task_id, None)],
                ),
                None => (None, false, Vec::new()),
            },
        };
        let context_refs_with_fork: Vec<TaskContextRefInput> = context_refs
            .iter()
            .cloned()
            .chain(fork_context_refs)
            .collect();

        let materialized_skills =
            SkillRegistry::new().materialize(Some(&workspace_path), &selected_skill_ids)?;
        let execution_prompt =
            ImageService::canonicalize_worktree_links(&execution_prompt, &worktree_path);
        let executor_user_prompt = strip_display_skill_context_blocks(&execution_prompt);
        let executor_prompt =
            apply_materialized_skills(&executor_user_prompt, materialized_skills.as_ref());
        let session_digests = self
            .collect_session_context_digests(&context_refs_with_fork)
            .await;
        let executor_prompt = apply_session_context(&executor_prompt, &session_digests);

        if let Err(err) = self
            .runtime()
            .image()
            .copy_task_images_to_worktree(&worktree_path, task.id)
            .await
        {
            warn!(
                task_id = %task.id,
                error = %err,
                "failed to copy task images to worktree"
            );
        }

        sqlx::query(
            "UPDATE task_runs SET branch_name = ?, target_branch = ?, container_ref = ?, workspace_path = ?, resume_session_id = ?, updated_at = datetime('now') WHERE id = ?",
        )
        .bind(branch_name.clone())
        .bind(target_branch.clone())
        .bind(&container_ref)
        .bind(&container_ref)
        .bind(resume_session_id.clone())
        .bind(run.id)
        .execute(self.pool())
        .await?;

        TaskRecord::update_worktree_state(
            self.pool(),
            task.id,
            Some(container_ref.clone()),
            false,
            true,
        )
        .await?;
        TaskRecord::update_branch(self.pool(), task.id, branch_name.clone()).await?;
        self.runtime().events().run_changed(run.id).await;
        self.runtime().events().task_changed(task.id).await;

        let agent_id = AgentProfile::ensure_default_desktop_profile(self.pool()).await?;
        let mut session = TaskSession::new(task.id, agent_id, Some(execution_prompt.clone()));
        session.task_run_id = Some(run.id);

        let handoff_from_session_id: Option<Uuid> = if let Some(ref external_id) = resume_session_id
        {
            sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM task_sessions WHERE external_session_id = ? ORDER BY updated_at DESC LIMIT 1",
            )
            .bind(external_id)
            .fetch_optional(self.pool())
            .await?
        } else {
            None
        };

        sqlx::query(
            "INSERT INTO task_sessions (id, task_id, task_run_id, agent_profile_id, external_session_id, prompt, summary, handoff_from_session_id, worktree_commit, state_snapshot, created_at, updated_at)
             VALUES (?, ?, ?, ?, NULL, ?, NULL, ?, NULL, NULL, ?, ?)",
        )
        .bind(session.id)
        .bind(session.task_id)
        .bind(session.task_run_id)
        .bind(session.agent_profile_id)
        .bind(&session.prompt)
        .bind(handoff_from_session_id)
        .bind(session.created_at)
        .bind(session.updated_at)
        .execute(self.pool())
        .await?;

        self.runtime().events().session_created(session.id).await;

        if !context_refs.is_empty() {
            TaskContextRef::replace_for_task_scope(
                self.pool(),
                task.id,
                Some(session.id),
                Some(run.id),
                &context_refs,
            )
            .await?;
        }

        self.runtime()
            .start_execution(ExecutionStartParams {
                wake_reports: self.wake_reports.clone(),
                task_run_id: run.id,
                executor_session_id: session.id,
                prompt: executor_prompt,
                workspace_path: worktree_path.clone(),
                resume_session_id: resume_session_id.clone(),
                fork_session,
                session_title_request: session_title_request(opens_session, &executor_user_prompt),
            })
            .await?;

        info!(
            task_run_id = %run.id,
            task_id = %task.id,
            project_id = %project.id,
            executor_session_id = %session.id,
            "[TaskService::open_session] execution started"
        );

        let updated_run = TaskRun::get(self.pool(), run.id).await?;
        Ok(ExecutionSessionStart {
            task_run: updated_run,
            task,
            project,
            executor_session_id: session.id,
        })
        }
        .await;

        match provision {
            Ok(start) => Ok(start),
            Err(err) => {
                warn!(task_run_id = %run_id, error = %err, "provisioning failed; the run fails");
                self.runtime()
                    .fail_unlaunched_run(run_id, &err.to_string())
                    .await;
                Err(err)
            }
        }
    }

    /// The directory a run may actually be resumed in.
    ///
    /// A recorded workspace can stop being a worktree: housekeeping reclaims
    /// idle worktrees (clearing the recorded path), and an interrupted cleanup
    /// takes the `.git` file and leaves the files. Resuming there would run the
    /// agent, and every later git operation, in a directory git does not
    /// recognise. Instead the worktree is rebuilt from the run's own branch,
    /// which restores everything the run committed; only uncommitted leftovers
    /// are unrecoverable, and they were already lost with the checkout. The
    /// rebuilt worktree is registered back on the task so housekeeping tracks
    /// it again.
    pub async fn ensure_run_workspace(
        &self,
        run: &TaskRun,
        project: &ProjectRecord,
    ) -> Result<PathBuf, RuntimeError> {
        let recorded = run
            .workspace_path
            .clone()
            .or_else(|| run.container_ref.clone())
            .map(PathBuf::from);
        let git = self.runtime().git();
        if let Some(shared) = SharedWorkspace::load(self.pool(), run.task_id).await? {
            let task = TaskRecord::get(self.pool(), run.task_id).await?;
            shared.validate(git, project, &task)?;
            return Ok(PathBuf::from(shared.path));
        }
        if let Some(recorded) = recorded.as_ref().filter(|path| git.is_repository(path)) {
            return Ok(recorded.clone());
        }

        let repo_path = PathBuf::from(&project.git_repo_path);
        let branch = match (git.is_repository(&repo_path), run.branch_name.clone()) {
            (true, Some(branch)) => branch,
            _ => {
                return match recorded {
                    Some(recorded) if recorded.exists() => Ok(recorded),
                    Some(_) => Err(RuntimeError::BadRequest("workspace path no longer exists")),
                    None => Err(RuntimeError::BadRequest(
                        "workspace path missing on task run",
                    )),
                }
            }
        };

        warn!(
            task_run_id = %run.id,
            workspace = ?recorded,
            branch = %branch,
            "run workspace is no longer a git worktree; rebuilding it from the branch"
        );
        let mut options = EnsureOptions::new(&branch)
            .with_owner(run.task_id)
            .create_branch();
        if let Some(target) = run.target_branch.clone() {
            options = options.with_base_branch(target);
        }
        let handle = self
            .runtime()
            .worktree()
            .ensure_worktree(&repo_path, options)
            .await?;
        TaskRecord::update_worktree_state(
            self.pool(),
            run.task_id,
            Some(handle.path.to_string_lossy().into_owned()),
            false,
            false,
        )
        .await?;
        self.runtime().events().task_changed(run.task_id).await;
        Ok(handle.path)
    }

    /// Moves a session to run its next turn on this computer or in Cloud. The
    /// files and the agent's conversation follow when the turn starts; only a
    /// session between turns, with no cloud result waiting, can move. A
    /// session on a remote host stays there: its conversation lives with the
    /// host's agent and it has no files here to carry.
    pub async fn move_session(
        &self,
        task_id: Uuid,
        location: ExecutionLocation,
    ) -> Result<(), RuntimeError> {
        if location != ExecutionLocation::Computer
            && SharedWorkspace::load(self.pool(), task_id).await?.is_some()
        {
            return Err(RuntimeError::BadRequest("shared delegation is local only"));
        }
        let current = SessionLocation::get(self.pool(), task_id).await?;
        if current == Some(location) {
            return Ok(());
        }
        if location.remote_host().is_some() || current.and_then(|c| c.remote_host()).is_some() {
            return Err(RuntimeError::BadRequest(
                "A session cannot move to or from a remote host; start a new session there instead",
            ));
        }
        let latest = TaskRun::latest_for_task(self.pool(), task_id)
            .await?
            .ok_or(RuntimeError::BadRequest(
                "The session has no turn to continue yet",
            ))?;
        if matches!(latest.status, RunStatus::Pending | RunStatus::Running) {
            return Err(RuntimeError::SessionBusy);
        }
        self.ensure_no_cloud_result_waiting(task_id).await?;
        if location == ExecutionLocation::Cloud {
            let workspace = latest
                .workspace_path
                .clone()
                .map(PathBuf::from)
                .ok_or(RuntimeError::BadRequest("Cloud requires a Git repository"))?;
            let git = self.runtime().git().clone();
            let is_repository = tokio::task::spawn_blocking(move || git.is_repository(&workspace))
                .await
                .map_err(|e| {
                    RuntimeError::Other(anyhow::anyhow!("git is-repository task failed: {e}"))
                })?;
            if !is_repository {
                return Err(RuntimeError::BadRequest("Cloud requires a Git repository"));
            }
            let agent = run_executor(&latest);
            if agent.is_some_and(|agent| !agent.runs_in_cloud()) {
                return Err(RuntimeError::BadRequest(
                    "This agent runs only on this computer, not in Cloud",
                ));
            }
        }
        SessionLocation::set(self.pool(), task_id, location).await?;
        self.runtime().events().task_changed(task_id).await;
        Ok(())
    }

    /// A cloud result kept aside because the session's files changed while
    /// the turn ran waits for a person's choice. A new turn would start from
    /// files that lack it, so none starts until the choice is made.
    async fn ensure_no_cloud_result_waiting(&self, task_id: Uuid) -> Result<(), RuntimeError> {
        if db::models::CloudTurn::waiting(self.pool(), task_id)
            .await?
            .is_some()
        {
            return Err(RuntimeError::BadRequest(
                "Choose what to do with the cloud result before sending another message",
            ));
        }
        Ok(())
    }

    async fn follow_up_execution_with_options(
        &self,
        previous_run: &TaskRun,
        prompt: String,
        image_ids: Option<Vec<Uuid>>,
        selected_skill_ids: Vec<String>,
        context_refs: Vec<TaskContextRefInput>,
        requested_profile: Option<ExecutorProfileId>,
    ) -> Result<ExecutionSessionStart, RuntimeError> {
        if prompt.trim().is_empty() {
            return Err(RuntimeError::BadRequest("prompt is required"));
        }

        let task = TaskRecord::get(self.pool(), previous_run.task_id).await?;
        if image_ids.as_ref().is_some_and(|v| !v.is_empty())
            && SharedWorkspace::load(self.pool(), task.id).await?.is_some()
        {
            return Err(RuntimeError::BadRequest(
                "shared delegates cannot stage image attachments",
            ));
        }
        self.ensure_no_cloud_result_waiting(task.id).await?;
        let project = ProjectRecord::get(self.pool(), task.project_id).await?;
        self.validate_context_refs_for_project(project.id, &context_refs)
            .await?;

        let resume_session_id = Some(
            self.resolve_required_resume_session_id_for_follow_up(previous_run)
                .await?,
        );

        let workspace_path_buf = self.ensure_run_workspace(previous_run, &project).await?;
        let workspace_path = workspace_path_buf.to_string_lossy().to_string();

        let prompt = ImageService::canonicalize_worktree_links(&prompt, &workspace_path_buf);
        let project_workspace_path = PathBuf::from(&project.git_repo_path);
        let skill_workspace_path =
            if project_workspace_path.is_absolute() && project_workspace_path.exists() {
                project_workspace_path
            } else {
                workspace_path_buf.clone()
            };
        let materialized_skills =
            SkillRegistry::new().materialize(Some(&skill_workspace_path), &selected_skill_ids)?;
        let executor_user_prompt = strip_display_skill_context_blocks(&prompt);
        let executor_prompt =
            apply_materialized_skills(&executor_user_prompt, materialized_skills.as_ref());
        let session_digests = self.collect_session_context_digests(&context_refs).await;
        let executor_prompt = apply_session_context(&executor_prompt, &session_digests);

        if let Some(ids) = image_ids.as_ref().filter(|items| !items.is_empty()) {
            if let Err(err) = self
                .runtime()
                .image()
                .link_images_to_task(task.id, ids)
                .await
            {
                warn!(
                    task_id = %task.id,
                    error = %err,
                    "failed to link uploaded images to task for follow-up"
                );
            }

            if let Err(err) = self
                .runtime()
                .image()
                .copy_images_by_ids_to_worktree(&workspace_path_buf, ids)
                .await
            {
                warn!(
                    task_id = %task.id,
                    error = %err,
                    "failed to copy uploaded images to worktree for follow-up"
                );
            }
        }

        let mut new_run =
            TaskRun::new_local(task.id, Some(run_reason(&self.wake_reports, "follow-up")));
        new_run.executor = Some(follow_up_profile(
            previous_run.executor.as_ref(),
            requested_profile.as_ref(),
        )?);
        new_run.branch_name = previous_run.branch_name.clone();
        new_run.target_branch = previous_run.target_branch.clone();
        new_run.container_ref = Some(workspace_path.clone());
        new_run.workspace_path = Some(workspace_path.clone());
        new_run.resume_session_id = resume_session_id.clone();
        self.insert_live_run(&new_run).await?;

        // As in open_session: once the run row exists, any provisioning
        // failure must land the run in a terminal state instead of leaving a
        // pending row with no executor behind it.
        let run_id = new_run.id;
        let provision: Result<ExecutionSessionStart, RuntimeError> = async {
        info!(
            new_task_run_id = %new_run.id,
            previous_task_run_id = %previous_run.id,
            task_id = %task.id,
            "[follow_up_execution] created new TaskRun for follow-up"
        );

        let agent_id = AgentProfile::ensure_default_desktop_profile(self.pool()).await?;
        let mut session = TaskSession::new(task.id, agent_id, Some(prompt.clone()));
        session.task_run_id = Some(new_run.id);

        let handoff_from_session_id: Option<Uuid> = if let Some(ref external_id) = resume_session_id
        {
            sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM task_sessions WHERE external_session_id = ? ORDER BY updated_at DESC LIMIT 1",
            )
            .bind(external_id)
            .fetch_optional(self.pool())
            .await?
        } else {
            None
        };

        sqlx::query(
            "INSERT INTO task_sessions (id, task_id, task_run_id, agent_profile_id, external_session_id, prompt, summary, handoff_from_session_id, worktree_commit, state_snapshot, created_at, updated_at)
             VALUES (?, ?, ?, ?, NULL, ?, NULL, ?, NULL, NULL, ?, ?)",
        )
        .bind(session.id)
        .bind(session.task_id)
        .bind(session.task_run_id)
        .bind(session.agent_profile_id)
        .bind(&session.prompt)
        .bind(handoff_from_session_id)
        .bind(session.created_at)
        .bind(session.updated_at)
        .execute(self.pool())
        .await?;
        self.runtime().events().session_created(session.id).await;

        if !context_refs.is_empty() {
            TaskContextRef::replace_for_task_scope(
                self.pool(),
                task.id,
                Some(session.id),
                Some(new_run.id),
                &context_refs,
            )
            .await?;
        }

        self.runtime()
            .start_execution(ExecutionStartParams {
                wake_reports: self.wake_reports.clone(),
                task_run_id: new_run.id,
                executor_session_id: session.id,
                prompt: executor_prompt,
                workspace_path: workspace_path_buf.clone(),
                resume_session_id,
                // A follow-up continues this task's own session; only a forked
                // task's first turn branches.
                fork_session: false,
                session_title_request: None,
            })
            .await?;

        let updated_run = TaskRun::get(self.pool(), new_run.id).await?;
        Ok(ExecutionSessionStart {
            task_run: updated_run,
            task,
            project,
            executor_session_id: session.id,
        })
        }
        .await;

        match provision {
            Ok(start) => Ok(start),
            Err(err) => {
                warn!(task_run_id = %run_id, error = %err, "provisioning failed; the run fails");
                self.runtime()
                    .fail_unlaunched_run(run_id, &err.to_string())
                    .await;
                Err(err)
            }
        }
    }

    /// The agent session a follow-up of `previous_run` resumes: the one its
    /// session recorded (the supervisor stores it before the run ends), else
    /// one its persisted log carries (logs of older builds), else the task's
    /// latest known one.
    async fn resolve_resume_session_id_for_follow_up(
        &self,
        previous_run: &TaskRun,
    ) -> Result<Option<String>, RuntimeError> {
        let by_run: Option<String> = sqlx::query_scalar(
            "SELECT external_session_id FROM task_sessions WHERE task_run_id = ? AND external_session_id IS NOT NULL ORDER BY updated_at DESC LIMIT 1",
        )
        .bind(previous_run.id)
        .fetch_optional(self.pool())
        .await?
        .flatten();
        if by_run.is_some() {
            return Ok(by_run);
        }

        let entries = self.runtime().fetch_logs(previous_run.id).await?;
        if let Some(session_id) = extract_session_id_from_entries(&entries) {
            if let Err(err) = sqlx::query(
                "UPDATE task_sessions SET external_session_id = ?, updated_at = datetime('now') WHERE task_run_id = ?",
            )
            .bind(&session_id)
            .bind(previous_run.id)
            .execute(self.pool())
            .await
            {
                warn!(
                    task_run_id = %previous_run.id,
                    error = %err,
                    "failed to backfill external_session_id from task run logs"
                );
            }
            return Ok(Some(session_id));
        }

        let by_task: Option<String> = sqlx::query_scalar(
            "SELECT external_session_id FROM task_sessions WHERE task_id = ? AND external_session_id IS NOT NULL ORDER BY updated_at DESC LIMIT 1",
        )
        .bind(previous_run.task_id)
        .fetch_optional(self.pool())
        .await?
        .flatten();
        Ok(by_task)
    }

    async fn resolve_required_resume_session_id_for_follow_up(
        &self,
        previous_run: &TaskRun,
    ) -> Result<String, RuntimeError> {
        let resume_session_id = self
            .resolve_resume_session_id_for_follow_up(previous_run)
            .await?;
        require_follow_up_resume_session_id(resume_session_id).inspect_err(|_| {
            warn!(
                previous_task_run_id = %previous_run.id,
                task_id = %previous_run.task_id,
                "cannot start follow-up because the previous executor session id is unavailable"
            );
        })
    }

    async fn workspace_path_for_task(&self, task_id: Uuid) -> Result<PathBuf, RuntimeError> {
        let task = TaskRecord::get(self.pool(), task_id).await?;
        let project = ProjectRecord::get(self.pool(), task.project_id).await?;
        Ok(PathBuf::from(project.git_repo_path))
    }

    /// Start a turn without checking the session is idle. Only the turn
    /// admission in `session_turns` calls this, holding the session's lock.
    pub(crate) async fn start_turn(
        &self,
        params: SendTaskMessageParams,
    ) -> Result<TaskMessageStart, RuntimeError> {
        let SendTaskMessageParams {
            task_id,
            prompt,
            options:
                MessageOptions {
                    execution_location,
                    mode,
                    executor_profile_id,
                    image_ids,
                    use_worktree,
                    target_branch,
                    selected_skill_ids,
                    context_refs,
                },
        } = params;

        let stored = SessionLocation::get(self.pool(), task_id).await?;
        if stored
            .zip(execution_location)
            .is_some_and(|(stored, requested)| stored != requested)
        {
            return Err(RuntimeError::BadRequest(
                "execution location cannot change after a session starts",
            ));
        }
        if image_ids.as_ref().is_some_and(|ids| !ids.is_empty()) {
            match stored {
                Some(ExecutionLocation::Cloud) => {
                    return Err(RuntimeError::BadRequest(
                        "Cloud image attachments are not supported yet",
                    ))
                }
                Some(ExecutionLocation::RemoteHost(_)) => {
                    return Err(RuntimeError::BadRequest(
                        "Image attachments are not supported on a remote host yet",
                    ))
                }
                Some(ExecutionLocation::Computer) | None => {}
            }
        }
        match mode {
            TaskMessageMode::New => {
                let execution = self
                    .open_session(StartExecutionSessionParams {
                        execution_location,
                        prompt: Some(prompt),
                        workspace_path: self.workspace_path_for_task(task_id).await?,
                        resume_session_id: None,
                        force_new_attempt: Some(true),
                        task_id: Some(task_id),
                        create_task_id: None,
                        executor_profile_id,
                        image_ids,
                        use_worktree,
                        target_branch,
                        selected_skill_ids,
                        context_refs,
                    })
                    .await?;

                Ok(TaskMessageStart {
                    execution,
                    continued_existing_run: false,
                    previous_task_run_id: None,
                })
            }
            TaskMessageMode::Auto | TaskMessageMode::Automation => {
                if let Some(latest_run) = TaskRun::latest_for_task(self.pool(), task_id).await? {
                    // Resume ids belong to one agent. Check the actual turn we
                    // will resume under the turn lock, before doing any work.
                    if let (TaskMessageMode::Automation, Some(requested), Some(previous)) =
                        (mode, &executor_profile_id, &latest_run.executor)
                    {
                        if requested.executor != previous.executor {
                            return Err(RuntimeError::Invalid(format!(
                                "This automation requires {requested}, but the session uses {previous}. \
                                 Choose the same agent or run in a new session."
                            )));
                        }
                    }
                    let execution = self
                        .follow_up_execution_with_options(
                            &latest_run,
                            prompt,
                            image_ids,
                            selected_skill_ids,
                            context_refs,
                            executor_profile_id,
                        )
                        .await?;
                    return Ok(TaskMessageStart {
                        execution,
                        continued_existing_run: true,
                        previous_task_run_id: Some(latest_run.id),
                    });
                }

                let execution = self
                    .open_session(StartExecutionSessionParams {
                        execution_location,
                        prompt: Some(prompt),
                        workspace_path: self.workspace_path_for_task(task_id).await?,
                        resume_session_id: None,
                        force_new_attempt: Some(false),
                        task_id: Some(task_id),
                        create_task_id: None,
                        executor_profile_id,
                        image_ids,
                        use_worktree,
                        target_branch,
                        selected_skill_ids,
                        context_refs,
                    })
                    .await?;

                Ok(TaskMessageStart {
                    execution,
                    continued_existing_run: false,
                    previous_task_run_id: None,
                })
            }
        }
    }

    /// Follow up on a task using its stable task ID.
    ///
    /// Finds the latest TaskRun for the given task and delegates to
    /// `follow_up_execution`. This avoids the problem where the frontend
    /// must track an ever-changing task_run_id between follow-ups.
    pub async fn follow_up_by_task(
        &self,
        task_id: Uuid,
        prompt: String,
    ) -> Result<ExecutionSessionStart, RuntimeError> {
        self.send_task_message(SendTaskMessageParams::text(task_id, prompt))
            .await
            .map(|result| result.execution)
    }

    /// Register the row of a run that is about to execute, pending: its
    /// live log store first (clients follow a run's log as soon as its row
    /// reaches them, before the agent starts), then the row and the task it
    /// puts in progress.
    pub async fn insert_live_run(&self, run: &TaskRun) -> Result<(), RuntimeError> {
        self.runtime().register_run(run).await
    }

    async fn require_branch_owner(&self, run: &TaskRun) -> Result<(), RuntimeError> {
        if self.delegated_workspace(run.task_id).await?.is_some() {
            return Err(RuntimeError::BadRequest(
                "this delegate shares a checkout; manage the branch from its owning session",
            ));
        }
        Ok(())
    }

    pub async fn merge_task_run(
        &self,
        run_id: Uuid,
        commit_message: Option<String>,
    ) -> Result<MergeOutcome, RuntimeError> {
        let run = TaskRun::get(self.pool(), run_id).await?;
        self.require_branch_owner(&run).await?;
        if run.worktree_deleted {
            return Err(RuntimeError::BadRequest(
                "worktree for this run has already been cleaned up",
            ));
        }

        let branch_name = run.branch_name.clone().ok_or(RuntimeError::BadRequest(
            "task run does not have an associated branch",
        ))?;
        let target_branch = run.target_branch.clone().ok_or(RuntimeError::BadRequest(
            "task run is missing target branch information",
        ))?;
        let worktree_path = PathBuf::from(run.container_ref.clone().ok_or(
            RuntimeError::BadRequest("task run is missing worktree metadata"),
        )?);
        if self.runtime().held_by_cloud_turn(&worktree_path) {
            return Err(RuntimeError::BadRequest(
                "This session's files are with its cloud turn. Try again when the turn ends.",
            ));
        }

        let task = TaskRecord::get(self.pool(), run.task_id).await?;
        let project = ProjectRecord::get(self.pool(), task.project_id).await?;
        let config = self.runtime().config().read().await;
        let merge_message = build_merge_commit_message(
            &task,
            commit_message,
            config.merge_commit_template.as_deref(),
        );
        drop(config);

        let short = short_id_from_uuid(&task.id);
        let snapshot_message = format!("chore: finalize task {short}");
        // Snapshot first: the merge squashes committed work only, and the replay
        // below refuses a dirty worktree. Then measure against the target. Both
        // are blocking git operations, so they run on the blocking pool.
        let (ahead, behind) = {
            let git = self.runtime().git().clone();
            let worktree = worktree_path.clone();
            let repo_path = project.git_repo_path.clone();
            let branch = branch_name.clone();
            let target = target_branch.clone();
            tokio::task::spawn_blocking(move || {
                let _ = git.commit_all(&worktree, &snapshot_message);
                git.get_branch_status(Path::new(&repo_path), &branch, &target)
            })
            .await
            .map_err(|e| {
                RuntimeError::Other(anyhow::anyhow!("git branch status task failed: {e}"))
            })?
            .map_err(RuntimeError::from)?
        };

        // Parallel sessions keep moving the target, so a branch that is behind
        // is the normal case, not an error. Replay it onto the target first; a
        // conflict stops here with the rebase left in progress for the user to
        // resolve, exactly as a manual rebase would. A branch with nothing ahead
        // skips the replay so the merge reports "nothing to merge" instead.
        if ahead > 0 && behind > 0 {
            self.rebase_task_run(run_id, target_branch.clone(), Some(target_branch.clone()))
                .await?;
        }

        // merge_changes runs a full squash with conflict detection; offload it
        // so the merge never stalls the async runtime's worker threads.
        let merge_commit = {
            let git = self.runtime().git().clone();
            let worktree = worktree_path.clone();
            let repo_path = project.git_repo_path.clone();
            let branch = branch_name.clone();
            let target = target_branch.clone();
            tokio::task::spawn_blocking(move || {
                git.merge_changes(
                    Path::new(&repo_path),
                    &worktree,
                    &branch,
                    &target,
                    &merge_message,
                )
            })
            .await
            .map_err(|e| RuntimeError::Other(anyhow::anyhow!("git merge task failed: {e}")))?
            .map_err(RuntimeError::from)?
        };

        TaskMerge::create_direct(
            self.pool(),
            task.id,
            target_branch.clone(),
            merge_commit.clone(),
        )
        .await?;
        TaskRecord::update_status(self.pool(), task.id, TaskStatus::Completed).await?;

        sqlx::query(
            "UPDATE task_runs SET after_head_commit = ?, updated_at = datetime('now') WHERE id = ?",
        )
        .bind(&merge_commit)
        .bind(run.id)
        .execute(self.pool())
        .await?;
        self.runtime().events().task_changed(task.id).await;
        self.runtime().events().run_changed(run.id).await;
        self.runtime().session_merged(task.id);

        Ok(MergeOutcome {
            merge_commit,
            target_branch,
        })
    }

    /// Record a tracked pull request's status. The moment it merges, the
    /// session is marked completed (an archived one stays archived) and the
    /// runtime hears that its work merged.
    pub async fn record_pr_status(
        &self,
        merge_id: Uuid,
        status: MergeStatus,
        merge_commit_sha: Option<String>,
    ) -> Result<PrStatusUpdate, RuntimeError> {
        let update =
            TaskMerge::update_pr_status(self.pool(), merge_id, status, merge_commit_sha).await?;
        if update.became_merged() {
            let task = TaskRecord::get(self.pool(), update.merge.task_id).await?;
            if task.status != TaskStatus::Cancelled {
                TaskRecord::update_status(self.pool(), task.id, TaskStatus::Completed).await?;
            }
            self.runtime().session_merged(task.id);
        }
        // The merge state is part of the session row the lists show.
        self.runtime()
            .events()
            .task_changed(update.merge.task_id)
            .await;
        Ok(update)
    }

    pub async fn rebase_task_run(
        &self,
        run_id: Uuid,
        new_base_branch: String,
        old_base_branch: Option<String>,
    ) -> Result<RebaseOutcome, RuntimeError> {
        let run = TaskRun::get(self.pool(), run_id).await?;
        self.require_branch_owner(&run).await?;
        if run.worktree_deleted {
            return Err(RuntimeError::BadRequest(
                "worktree for this run has already been cleaned up",
            ));
        }

        let branch_name = run.branch_name.clone().ok_or(RuntimeError::BadRequest(
            "task run does not have an associated branch",
        ))?;
        let default_target_branch = run.target_branch.clone().ok_or(RuntimeError::BadRequest(
            "task run is missing target branch information",
        ))?;
        let worktree_path = PathBuf::from(run.container_ref.clone().ok_or(
            RuntimeError::BadRequest("task run is missing worktree metadata"),
        )?);
        if self.runtime().held_by_cloud_turn(&worktree_path) {
            return Err(RuntimeError::BadRequest(
                "This session's files are with its cloud turn. Try again when the turn ends.",
            ));
        }
        let task = TaskRecord::get(self.pool(), run.task_id).await?;
        let project = ProjectRecord::get(self.pool(), task.project_id).await?;

        // A fork's branch starts on its anchor: the state the source session
        // ended on, which is what the forked conversation is about. Until the
        // fork commits something of its own there is nothing for a rebase to
        // replay, so it would move the branch to the base tip and leave the
        // anchor behind — undoing the one thing forking took care to preserve.
        // Refuse, rather than let the "behind" badge talk the user into it.
        let repo_path = PathBuf::from(&project.git_repo_path);
        let anchor_commit =
            fork_anchor_commit(&TaskContextRef::list_by_task_id(self.pool(), task.id).await?)
                .and_then(|rev| self.runtime().git().resolve_commit_sha(&repo_path, &rev));
        let branch_tip = self
            .runtime()
            .git()
            .resolve_commit_sha(&repo_path, &branch_name);
        if rebase_would_only_discard_anchor(branch_tip.as_deref(), anchor_commit.as_deref()) {
            return Err(RuntimeError::RebaseWouldDiscardForkAnchor);
        }

        let old_base = old_base_branch.unwrap_or(default_target_branch.clone());
        // A rebase shells out to git and can take seconds on a large history;
        // keep it off the async worker threads.
        {
            let git = self.runtime().git().clone();
            let new_base = new_base_branch.clone();
            tokio::task::spawn_blocking(move || {
                git.rebase_branch(
                    &repo_path,
                    &worktree_path,
                    &new_base,
                    &old_base,
                    &branch_name,
                )
            })
            .await
            .map_err(|e| RuntimeError::Other(anyhow::anyhow!("git rebase task failed: {e}")))?
            .map_err(RuntimeError::from)?;
        }

        sqlx::query(
            "UPDATE task_runs SET target_branch = ?, updated_at = datetime('now') WHERE id = ?",
        )
        .bind(&new_base_branch)
        .bind(run.id)
        .execute(self.pool())
        .await?;
        self.runtime().events().run_changed(run.id).await;

        Ok(RebaseOutcome { new_base_branch })
    }

    pub async fn list_task_run_branches(
        &self,
        run_id: Uuid,
    ) -> Result<Vec<BranchInfo>, RuntimeError> {
        let run = TaskRun::get(self.pool(), run_id).await?;
        let task = TaskRecord::get(self.pool(), run.task_id).await?;
        let project = ProjectRecord::get(self.pool(), task.project_id).await?;
        // Listing branches walks refs via git2; offload it so this frequently
        // polled endpoint never blocks an async worker thread.
        let git = self.runtime().git().clone();
        let repo_path = project.git_repo_path.clone();
        let branches = crate::perf::spawn_blocking_instrumented("git.list_branches", move || {
            git.list_branches(&repo_path)
        })
        .await
        .map_err(|e| RuntimeError::Other(anyhow::anyhow!("git list-branches task failed: {e}")))?
        .map_err(RuntimeError::from)?;
        Ok(branches)
    }

    /// Get the branch status for a task run, returning commits ahead and behind the target branch.
    pub async fn get_task_run_branch_status(
        &self,
        run_id: Uuid,
    ) -> Result<TaskRunBranchStatus, RuntimeError> {
        let run = TaskRun::get(self.pool(), run_id).await?;

        let merges = TaskMerge::find_by_task(self.pool(), run.task_id)
            .await
            .unwrap_or_default();

        let branch_name = match &run.branch_name {
            Some(name) => name.clone(),
            None => {
                return Ok(TaskRunBranchStatus {
                    commits_ahead: None,
                    commits_behind: None,
                    has_changes_to_merge: None,
                    target_branch: run.target_branch,
                    is_rebase_in_progress: false,
                    merges,
                    conflicted_files: Vec::new(),
                    conflict_op: None,
                });
            }
        };

        let target_branch = match &run.target_branch {
            Some(target) => target.clone(),
            None => {
                return Ok(TaskRunBranchStatus {
                    commits_ahead: None,
                    commits_behind: None,
                    has_changes_to_merge: None,
                    target_branch: None,
                    is_rebase_in_progress: false,
                    merges,
                    conflicted_files: Vec::new(),
                    conflict_op: None,
                });
            }
        };

        let task = TaskRecord::get(self.pool(), run.task_id).await?;
        let project = ProjectRecord::get(self.pool(), task.project_id).await?;

        let worktree_path = run.container_ref.as_ref().map(PathBuf::from);

        // git2 work here (conflict scans plus a graph_ahead_behind revwalk) is
        // synchronous and can take a long time on large repositories. This
        // endpoint is polled frequently for every visible run, so offload the
        // whole block to the blocking pool in a single hop. Running it inline
        // on an async worker thread starves the runtime: enough concurrent
        // polls block every worker and the whole server stops making progress.
        let git = self.runtime().git().clone();
        let repo_path = project.git_repo_path.clone();
        let branch_for_status = branch_name.clone();
        let target_for_status = target_branch.clone();
        let (is_rebase_in_progress, conflicted_files, conflict_op, status) =
            crate::perf::spawn_blocking_instrumented("git.branch_status", move || {
                let (in_rebase, conflicts, op) = match worktree_path.as_deref() {
                    Some(path) => {
                        let in_rebase = git.is_rebase_in_progress(path).unwrap_or(false);
                        let conflicts = git.get_conflicted_files(path).unwrap_or_default();
                        let op = if conflicts.is_empty() {
                            None
                        } else {
                            git.detect_conflict_op(path).unwrap_or(None)
                        };
                        (in_rebase, conflicts, op)
                    }
                    None => (false, Vec::new(), None),
                };
                let status = git
                    .get_branch_status(&repo_path, &branch_for_status, &target_for_status)
                    .map(|(ahead, behind)| {
                        // Nothing ahead lands nothing; skip the merge simulation.
                        let has_changes = if ahead == 0 {
                            Some(false)
                        } else {
                            git.merge_would_change_base(
                                &repo_path,
                                &branch_for_status,
                                &target_for_status,
                            )
                            .inspect_err(|err| {
                                warn!(error = %err, "failed to simulate merge for branch status")
                            })
                            .ok()
                        };
                        (ahead, behind, has_changes)
                    });
                (in_rebase, conflicts, op, status)
            })
            .await
            .map_err(|e| {
                RuntimeError::Other(anyhow::anyhow!("git branch-status task failed: {e}"))
            })?;

        match status {
            Ok((ahead, behind, has_changes_to_merge)) => Ok(TaskRunBranchStatus {
                commits_ahead: Some(ahead),
                commits_behind: Some(behind),
                has_changes_to_merge,
                target_branch: Some(target_branch),
                is_rebase_in_progress,
                merges,
                conflicted_files,
                conflict_op,
            }),
            Err(err) => {
                warn!(
                    run_id = %run_id,
                    error = %err,
                    "failed to get branch status"
                );
                Ok(TaskRunBranchStatus {
                    commits_ahead: None,
                    commits_behind: None,
                    has_changes_to_merge: None,
                    target_branch: Some(target_branch),
                    is_rebase_in_progress,
                    merges,
                    conflicted_files,
                    conflict_op,
                })
            }
        }
    }

    /// Abort any in-progress conflict (rebase, merge, cherry-pick, revert) in the task run's worktree.
    pub async fn abort_conflicts(&self, run_id: Uuid) -> Result<(), RuntimeError> {
        let run = TaskRun::get(self.pool(), run_id).await?;
        self.require_branch_owner(&run).await?;
        let worktree_path = run
            .container_ref
            .as_ref()
            .map(PathBuf::from)
            .ok_or_else(|| RuntimeError::BadRequest("no worktree path available"))?;

        self.runtime()
            .git()
            .abort_conflicts(&worktree_path)
            .map_err(RuntimeError::from)
    }

    pub async fn mark_worktree_deleted(&self, run_id: Uuid) -> Result<(), RuntimeError> {
        let maybe_task_id =
            sqlx::query_scalar::<_, Uuid>("SELECT task_id FROM task_runs WHERE id = ?")
                .bind(run_id)
                .fetch_optional(self.pool())
                .await?;
        let Some(task_id) = maybe_task_id else {
            return Ok(());
        };

        sqlx::query(
            "UPDATE task_runs SET worktree_deleted = 1, container_ref = NULL, workspace_path = NULL, updated_at = ? WHERE id = ?",
        )
        .bind(Utc::now())
        .bind(run_id)
        .execute(self.pool())
        .await?;

        TaskRecord::mark_worktree_deleted(self.pool(), task_id, true).await?;
        self.runtime().events().run_changed(run_id).await;
        self.runtime().events().task_changed(task_id).await;
        Ok(())
    }
}

/// Whether `run` was produced by the same executor the next turn will use.
///
/// Compares only the runtime, not the model or reasoning effort: those can
/// change freely within one executor's session, but a session id never crosses
/// from one executor to another. A run with no label predates labelling and
/// cannot be matched, so it is treated as a mismatch.
fn run_targets_executor(run: &TaskRun, executor: &ExecutorProfileId) -> bool {
    run_executor(run) == Some(executor.executor)
}

/// Whether a fork of `run` can duplicate its session: only an executor with a
/// fork primitive can continue a session under a new id. Any other fork
/// carries a digest of the source instead.
fn run_forks_natively(run: &TaskRun) -> bool {
    run_executor(run).is_some_and(BaseCodingAgent::forks_sessions)
}

/// The executor that produced `run`, or `None` for a run that records no
/// agent chro knows.
fn run_executor(run: &TaskRun) -> Option<BaseCodingAgent> {
    run.executor
        .as_ref()
        .cloned()
        .map(|profile| profile.executor)
}

/// The agent a follow-up of a run executes with.
///
/// The runtime (executor) and variant are fixed by the prior run; a follow-up
/// only lets the user pick a different model / reasoning for the next turn, and
/// only when the request still targets the same runtime. Switching runtimes
/// mid-session is impossible here on purpose (that path is handoff, since resume
/// ids are executor-specific). A missing model/reasoning in the request keeps
/// the prior value rather than clobbering it with a default. A run that
/// records no agent cannot be continued: guessing one would resume another
/// agent's session.
fn follow_up_profile(
    previous: Option<&server_contract::ExecutorProfileId>,
    requested: Option<&ExecutorProfileId>,
) -> Result<server_contract::ExecutorProfileId, RuntimeError> {
    let previous = previous.ok_or(RuntimeError::BadRequest(
        "this session's last turn records no agent chro knows, so it cannot be continued; start a new session",
    ))?;
    let mut profile = previous.clone();
    if let Some(req) = requested.filter(|r| r.executor == profile.executor) {
        if req.model.is_some() {
            profile.model = req.model.clone();
        }
        if req.reasoning_effort.is_some() {
            profile.reasoning_effort = req.reasoning_effort.clone();
        }
        if req.speed.is_some() {
            profile.speed = req.speed;
        }
    }
    Ok(profile)
}

fn infer_task_title(prompt: &str) -> String {
    prompt_title(prompt)
        .unwrap_or_else(|| format!("Session {}", Utc::now().format("%Y-%m-%d %H:%M")))
}

/// The first line the user wrote, past attachments and context blocks; None
/// when the prompt carries no text of its own.
fn prompt_title(prompt: &str) -> Option<String> {
    let text = extract_task_text(prompt);
    let line = text.lines().find(|line| !line.trim().is_empty())?;
    Some(line.trim().chars().take(80).collect())
}

fn infer_task_description(prompt: &str) -> Option<String> {
    let text = extract_task_text(prompt);
    if text.is_empty() {
        return None;
    }

    let mut seen_title = false;
    let description = text
        .lines()
        .filter(|line| {
            if !seen_title && !line.trim().is_empty() {
                seen_title = true;
                return false;
            }
            true
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();

    if description.is_empty() {
        None
    } else {
        Some(description)
    }
}

/// The text a run that opens a session is titled from: what the person wrote,
/// before the skills and session digests chro adds for the agent. `None` for a
/// follow-up, which continues a session that already has its title.
fn session_title_request(opens_session: bool, user_prompt: &str) -> Option<String> {
    opens_session.then(|| extract_task_text(user_prompt))
}

fn extract_task_text(prompt: &str) -> String {
    // Drop image attachments first so a leading image cannot shield the
    // metadata blocks that follow it (otherwise the `<context>` line survives
    // and leaks into the inferred title).
    let without_images = prompt
        .trim()
        .lines()
        .filter(|line| !is_image_markdown_line(line.trim()))
        .collect::<Vec<_>>()
        .join("\n");
    strip_leading_prompt_metadata_blocks(without_images.trim())
        .trim()
        .to_string()
}

fn strip_leading_prompt_metadata_blocks(prompt: &str) -> &str {
    let mut remaining = prompt;
    while let Some((_, after_block)) = take_leading_tag_block(remaining, "<context>", "</context>")
        .or_else(|| take_leading_tag_block(remaining, "<skills_context>", "</skills_context>"))
    {
        remaining = after_block.trim_start();
    }
    remaining
}

fn strip_display_skill_context_blocks(prompt: &str) -> String {
    let mut remaining = prompt.trim_start();
    let mut kept_blocks: Vec<&str> = Vec::new();
    let mut removed_skill_context = false;

    loop {
        if let Some((_, after_block)) =
            take_leading_tag_block(remaining, "<skills_context>", "</skills_context>")
        {
            removed_skill_context = true;
            remaining = after_block.trim_start();
            continue;
        }

        if let Some((block, after_block)) =
            take_leading_tag_block(remaining, "<context>", "</context>")
        {
            kept_blocks.push(block.trim_end());
            remaining = after_block.trim_start();
            continue;
        }

        break;
    }

    if !removed_skill_context {
        return prompt.to_string();
    }

    if kept_blocks.is_empty() {
        return remaining.to_string();
    }

    let prefix = kept_blocks.join("\n\n");
    if remaining.is_empty() {
        prefix
    } else {
        format!("{}\n\n{}", prefix, remaining)
    }
}

fn take_leading_tag_block<'a>(
    prompt: &'a str,
    open_tag: &str,
    close_tag: &str,
) -> Option<(&'a str, &'a str)> {
    let rest = prompt.strip_prefix(open_tag)?;
    let close_start = rest.find(close_tag)?;
    let block_end = open_tag.len() + close_start + close_tag.len();
    Some((&prompt[..block_end], &prompt[block_end..]))
}

fn is_image_markdown_line(line: &str) -> bool {
    line.starts_with("![") && line.contains("](") && line.ends_with(')')
}

fn normalize_optional_text(value: Option<String>) -> Option<String> {
    value.and_then(|value| {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

fn short_id_from_uuid(id: &Uuid) -> String {
    id.to_string()
        .split('-')
        .next()
        .unwrap_or_default()
        .to_string()
}

/// One delegated result, rendered for the barrier wake packet.
fn build_handoff_packet(
    child_title: &str,
    shared: Option<DelegateWorkspace>,
    branch: Option<&str>,
    workspace_path: Option<&str>,
    commit: Option<&str>,
    summary: Option<&str>,
) -> String {
    let mut packet = format!("Task: \"{child_title}\"\n");
    if let Some(mode) = shared {
        packet.push_str(match mode {
            DelegateWorkspace::Same => {
                "Read-only review of a shared checkout. No branch to merge.\n"
            }
            DelegateWorkspace::SameEdit => {
                "Shared edit. Inspect the working tree in place. No child branch to merge.\n"
            }
        });
    }
    match (branch, workspace_path) {
        (Some(branch), Some(path)) => {
            packet.push_str(&format!("Branch: {branch} (worktree: {path})\n"))
        }
        (Some(branch), None) => packet.push_str(&format!("Branch: {branch}\n")),
        (None, Some(path)) => packet.push_str(&format!("Workspace: {path}\n")),
        (None, None) => {}
    }
    if let Some(commit) = commit {
        packet.push_str(&format!("Commit: {commit}\n"));
    }
    packet.push_str("Result:\n");
    packet.push_str(summary.unwrap_or("(the task produced no summary)"));
    packet
}

/// The wake prompt the barrier delivers to the delegating session.
///
/// This text is exactly what the woken model reads, and exactly what its
/// conversation shows as the turn's prompt: the surface and the model see the
/// same thing.
fn build_approval_pending_wake_prompt(
    child_title: &str,
    tool_name: &str,
    approval_id: &str,
) -> String {
    format!(
        "A task you delegated (\"{child_title}\") is paused waiting for approval to use {tool_name}. \
It cannot proceed until someone responds.\n\n\
Review it with `chro approval show {approval_id}`, then respond with \
`chro approval respond {approval_id} --approve` or `--deny --reason \"...\"`. \
For an AskUserQuestion prompt, answer with `--answer \"question=option\"`.\n\n\
If this is outside what you were asked to oversee, leave it for the user instead."
    )
}

/// Why a turn runs, as its run records it. A turn that delivers delegation
/// reports says so: clients tell its prompt from the user's by this.
fn run_reason(wake_reports: &[Uuid], started_as: &str) -> String {
    if wake_reports.is_empty() {
        started_as
    } else {
        server_contract::DELEGATION_REPORT_RUN
    }
    .to_owned()
}

/// A busy parent may accumulate several turns of the same child. Keep
/// each run's own result, compact adjacent identical results from that
/// child, and count children by identity, never by title or packet count.
fn build_barrier_wake_prompt(packets: Vec<(Uuid, Uuid, String)>) -> String {
    let mut children = HashSet::new();
    let mut runs = HashSet::new();
    let mut groups: Vec<(Uuid, String, usize)> = Vec::new();
    for (child, run, text) in packets {
        if !runs.insert(run) {
            continue;
        }
        children.insert(child);
        if let Some((previous, body, count)) = groups.last_mut() {
            if *previous == child && *body == text {
                *count += 1;
                continue;
            }
        }
        groups.push((child, text, 1));
    }
    let header = match (children.len(), runs.len()) {
        (1, 1) => "A task you delegated has finished.".to_string(),
        (1, turns) => format!("{turns} turns of one delegated task have finished."),
        (tasks, turns) if tasks == turns => {
            format!("All {tasks} tasks you delegated have finished.")
        }
        (tasks, turns) => format!("{turns} turns of {tasks} delegated tasks have finished."),
    };
    let bodies = groups
        .into_iter()
        .map(|(_, text, count)| {
            if count == 1 {
                text
            } else {
                format!("Same result for {count} consecutive turns.\n{text}")
            }
        })
        .collect::<Vec<_>>();
    format!(
        "{header}\n\n{}\n\nIntegrate these results into your ongoing work: review them, and merge or build on the branches if appropriate.",
        bodies.join("\n\n---\n\n"),
    )
}

/// The commit a forked task started from, when it has one.
///
/// A task that was never forked carries no fork edge, and a non-git fork
/// (General chat, non-git project) records an anchor without a commit: both
/// mean there is no code checkpoint to protect.
fn fork_anchor_commit(refs: &[TaskContextRef]) -> Option<String> {
    refs.iter()
        .find(|r| r.kind == "fork")
        .and_then(|r| r.metadata_json.as_deref())
        .and_then(|json| serde_json::from_str::<ForkAnchor>(json).ok())
        .and_then(|anchor| anchor.commit)
}

/// True when a rebase would do nothing except move a fork off its anchor.
///
/// Both sides are resolved shas, so this is simply "the branch is still exactly
/// where the fork put it". Without an anchor the caller is an ordinary task,
/// whose no-commits-yet branch may legitimately catch up to its base.
fn rebase_would_only_discard_anchor(branch_tip: Option<&str>, anchor_commit: Option<&str>) -> bool {
    matches!((branch_tip, anchor_commit), (Some(tip), Some(anchor)) if tip == anchor)
}

/// Name a forked session after its source, numbering repeats. This is the
/// provisional name the fork carries until its first prompt says where it
/// diverges.
fn fork_title(source_title: &str) -> String {
    let base = source_title.trim();
    let (stem, next) = match base.rsplit_once(" (") {
        Some((stem, tail)) => match tail.strip_suffix(')').and_then(|n| n.parse::<u32>().ok()) {
            Some(n) => (stem.trim(), n.saturating_add(1)),
            None => (base, 2),
        },
        None => (base, 2),
    };
    format!("{stem} ({next})")
}

fn extract_session_id_from_entries(entries: &[LogEntry]) -> Option<String> {
    entries.iter().rev().find_map(|entry| match entry {
        LogEntry::SessionId(id) if !id.trim().is_empty() => Some(id.clone()),
        _ => None,
    })
}

fn require_follow_up_resume_session_id(session_id: Option<String>) -> Result<String, RuntimeError> {
    match session_id {
        Some(session_id) if !session_id.trim().is_empty() => Ok(session_id),
        _ => Err(RuntimeError::BadRequest(FOLLOW_UP_MISSING_SESSION_ID_ERROR)),
    }
}

fn build_merge_commit_message(
    task: &TaskRecord,
    override_message: Option<String>,
    template: Option<&str>,
) -> String {
    if let Some(message) = override_message {
        let trimmed = message.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    let short = short_id_from_uuid(&task.id);
    let tmpl = template.unwrap_or(DEFAULT_MERGE_COMMIT_TEMPLATE);
    let description = task
        .description
        .as_ref()
        .map(|d| d.trim())
        .filter(|d| !d.is_empty())
        .map(String::from);
    render_merge_commit_template(
        tmpl,
        &task.title,
        &task.id.to_string(),
        &short,
        description.as_deref(),
    )
}

fn resolve_use_worktree_mode(is_git_repository: bool, requested: Option<bool>) -> bool {
    if !is_git_repository {
        return false;
    }

    requested.unwrap_or(true)
}

/// Per-task working directory for a scratch chat, nested under the chats root.
/// Keyed on the task id so every run of the same chat reuses one subfolder
/// (resume lands in the same place), while distinct chats never collide.
fn scratch_chat_dir(chats_root: &Path, task_title: &str, task_id: &str) -> PathBuf {
    chats_root.join(worktree_dir_name(task_title, task_id))
}

#[cfg(test)]
mod tests {
    #[test]
    fn address_comes_from_the_first_directory_reference() {
        use db::models::TaskContextRefInput;
        let refs = vec![
            TaskContextRefInput::file("README.md", true, None),
            TaskContextRefInput::file("apps/desktop/", false, None),
            TaskContextRefInput::file("crates", false, None),
        ];
        assert_eq!(
            super::home_dir_from_refs(&refs).as_deref(),
            Some("apps/desktop")
        );
        assert_eq!(super::home_dir_from_refs(&refs[..1]), None);
        assert_eq!(super::home_dir_from_refs(&[]), None);
        let escaping = vec![TaskContextRefInput::file("../outside", false, None)];
        assert_eq!(super::home_dir_from_refs(&escaping), None);
    }

    use super::*;

    /// Forking a claude session and running its first turn on codex used to hand
    /// codex a claude session id, which it rejects with "no rollout found for
    /// thread id". Cross-executor forks must fall back to a digest instead.
    #[test]
    fn run_targets_executor_rejects_a_different_executor() {
        use server_contract::BaseCodingAgent;

        let claude = ExecutorProfileId::new(BaseCodingAgent::ClaudeCode);
        let codex = ExecutorProfileId::new(BaseCodingAgent::Codex);

        let mut run = TaskRun::new_local(Uuid::new_v4(), None);
        run.executor = Some(claude.clone());

        assert!(run_targets_executor(&run, &claude));
        assert!(!run_targets_executor(&run, &codex));

        // Model / reasoning differences stay within one executor's session.
        let claude_other_model = ExecutorProfileId {
            model: Some("claude-opus-4-8".to_string()),
            ..claude.clone()
        };
        assert!(run_targets_executor(&run, &claude_other_model));

        // A run with no recorded agent cannot be matched, so it must not be
        // resumed.
        run.executor = None;
        assert!(!run_targets_executor(&run, &claude));
    }

    /// agy's ACP server offers no `session/fork`, so a native fork of an agy
    /// session failed its first turn with "failed to spawn agent fork". A
    /// fork must duplicate the session only when the source's executor can.
    #[test]
    fn run_forks_natively_only_on_an_executor_that_forks() {
        use server_contract::BaseCodingAgent;

        let mut run = TaskRun::new_local(Uuid::new_v4(), None);
        let agent = |agent| Some(ExecutorProfileId::new(agent));

        run.executor = agent(BaseCodingAgent::ClaudeCode);
        assert!(run_forks_natively(&run));

        run.executor = agent(BaseCodingAgent::Antigravity);
        assert!(!run_forks_natively(&run));

        run.executor = agent(BaseCodingAgent::Gemini);
        assert!(!run_forks_natively(&run));

        run.executor = agent(BaseCodingAgent::Codex);
        assert!(run_forks_natively(&run));

        // A run with no recorded agent cannot be resumed at all.
        run.executor = None;
        assert!(!run_forks_natively(&run));
    }

    #[test]
    fn astra_effort_changes_only_the_next_turn() {
        use server_contract::ReasoningEffort;
        let mut prior = ExecutorProfileId::new(BaseCodingAgent::Codex);
        prior.model = Some("gpt-6.3-astra".into());
        prior.reasoning_effort = Some(ReasoningEffort::Medium);
        let mut pick = ExecutorProfileId::new(BaseCodingAgent::Codex);
        pick.reasoning_effort = Some(ReasoningEffort::High);
        let next = follow_up_profile(Some(&prior), Some(&pick)).unwrap();
        assert_eq!(prior.reasoning_effort, Some(ReasoningEffort::Medium));
        assert_eq!(next.reasoning_effort, Some(ReasoningEffort::High));
        assert_eq!(next.model, prior.model);
        assert_eq!(follow_up_profile(Some(&next), None).unwrap(), next);
        pick.executor = BaseCodingAgent::ClaudeCode;
        assert_eq!(follow_up_profile(Some(&prior), Some(&pick)).unwrap(), prior);
    }

    /// A follow-up keeps the session's agent, takes the model the person
    /// picked for it, and refuses a run that records no agent instead of
    /// running the default one.
    #[test]
    fn a_follow_up_keeps_the_sessions_agent_and_refuses_an_unknown_one() {
        use server_contract::BaseCodingAgent;

        let codex = ExecutorProfileId::new(BaseCodingAgent::Codex);
        let picked = ExecutorProfileId {
            model: Some("gpt-6".to_string()),
            ..ExecutorProfileId::new(BaseCodingAgent::Codex)
        };
        let next = follow_up_profile(Some(&codex), Some(&picked)).unwrap();
        assert_eq!(next.model.as_deref(), Some("gpt-6"));

        let other_agent = ExecutorProfileId::new(BaseCodingAgent::ClaudeCode);
        let next = follow_up_profile(Some(&codex), Some(&other_agent)).unwrap();
        assert_eq!(next, codex, "the session's agent stays");

        assert!(matches!(
            follow_up_profile(None, Some(&picked)),
            Err(RuntimeError::BadRequest(_))
        ));
    }

    /// The wake packet is the delegating model's entire view of the results,
    /// so every field a handoff has must appear, and every field it lacks must
    /// degrade silently instead of printing an empty line.
    #[test]
    fn barrier_wake_prompt_carries_packets_and_degrades_per_field() {
        let full = build_handoff_packet(
            "DB schema migration",
            None,
            Some("ch/a1b2"),
            Some("/worktrees/ch/a1b2"),
            Some("b7d9e2f"),
            Some("Applied the migration and updated the models."),
        );
        assert!(full.contains("Task: \"DB schema migration\""));
        assert!(full.contains("Branch: ch/a1b2 (worktree: /worktrees/ch/a1b2)"));
        assert!(full.contains("Commit: b7d9e2f"));
        assert!(full.contains("Applied the migration and updated the models."));

        // A General-chat child has no git side at all.
        let bare = build_handoff_packet("meeting notes", None, None, None, None, None);
        assert!(!bare.contains("Branch"));
        assert!(!bare.contains("Commit:"));
        assert!(!bare.contains("Workspace:"));
        assert!(bare.contains("(the task produced no summary)"));

        let packet = (Uuid::new_v4(), Uuid::new_v4(), full);
        let single = build_barrier_wake_prompt(vec![packet.clone()]);
        assert!(single.starts_with("A task you delegated has finished."));
        assert!(single.contains("Integrate these results"));

        let multi = build_barrier_wake_prompt(vec![packet, (Uuid::new_v4(), Uuid::new_v4(), bare)]);
        assert!(multi.starts_with("All 2 tasks you delegated have finished."));
        assert!(multi.contains("\n\n---\n\n"));
    }

    #[test]
    fn only_a_turn_that_delivers_reports_is_recorded_as_a_delegation_report() {
        assert_eq!(run_reason(&[], "follow-up"), "follow-up");
        assert_eq!(
            run_reason(&[Uuid::new_v4()], "follow-up"),
            server_contract::DELEGATION_REPORT_RUN
        );
    }

    #[test]
    fn barrier_wake_distinguishes_nine_reviews_of_one_child_from_nine_children() {
        let child = Uuid::new_v4();
        let mut packets: Vec<_> = (0..9)
            .map(|_| (child, Uuid::new_v4(), "review".to_owned()))
            .collect();
        packets.push(packets[0].clone());
        let prompt = build_barrier_wake_prompt(packets);
        assert!(prompt.starts_with("9 turns of one delegated task"));
        assert!(prompt.contains("Same result for 9 consecutive turns."));
        assert_eq!(prompt.matches("\nreview\n").count(), 1);
    }

    #[test]
    fn barrier_wake_preserves_changed_results_and_distinct_children_with_the_same_text() {
        let child = Uuid::new_v4();
        let prompt = build_barrier_wake_prompt(vec![
            (child, Uuid::new_v4(), "first result".into()),
            (child, Uuid::new_v4(), "revised result".into()),
            (Uuid::new_v4(), Uuid::new_v4(), "revised result".into()),
        ]);
        assert!(prompt.starts_with("3 turns of 2 delegated tasks"));
        assert!(prompt.contains("first result\n\n---\n\nrevised result"));
        assert_eq!(prompt.matches("revised result").count(), 2);
    }

    #[test]
    fn approval_pending_wake_prompt_carries_actionable_cli() {
        let prompt = build_approval_pending_wake_prompt("indexer rewrite", "Bash", "appr-123");
        // The parent must know which child, what it is blocked on, and the
        // exact commands to unblock it — otherwise the wake is not actionable.
        assert!(prompt.contains("indexer rewrite"));
        assert!(prompt.contains("Bash"));
        assert!(prompt.contains("chro approval show appr-123"));
        assert!(prompt.contains("chro approval respond appr-123 --approve"));
        assert!(prompt.contains("--deny"));
        assert!(prompt.contains("--answer"));
    }

    fn context_ref(kind: &str, metadata_json: Option<String>) -> TaskContextRef {
        TaskContextRef {
            id: Uuid::new_v4(),
            task_id: Uuid::new_v4(),
            task_session_id: None,
            task_run_id: None,
            kind: kind.to_string(),
            target_task_id: None,
            target_session_id: None,
            path: None,
            branch: None,
            mode: "native".to_string(),
            label: None,
            metadata_json,
            sort_order: 0,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    /// A fork records the commit it started from. The guard that keeps a rebase
    /// from throwing that point away has to read it back off the edge.
    #[test]
    fn fork_anchor_commit_reads_the_git_anchor() {
        let anchor = ForkAnchor {
            run_id: Uuid::new_v4(),
            message_uuid: None,
            commit: Some("a4f2e1c".to_string()),
        };
        let refs = vec![
            context_ref("file", None),
            context_ref("fork", serde_json::to_string(&anchor).ok()),
        ];
        assert_eq!(fork_anchor_commit(&refs).as_deref(), Some("a4f2e1c"));

        // A task nobody forked has no anchor at all, and a non-git fork
        // (General chat) records one without a commit: neither has a code
        // checkpoint to protect.
        assert_eq!(fork_anchor_commit(&[context_ref("session", None)]), None);
        let scratch = ForkAnchor {
            run_id: Uuid::new_v4(),
            message_uuid: None,
            commit: None,
        };
        assert_eq!(
            fork_anchor_commit(&[context_ref("fork", serde_json::to_string(&scratch).ok())]),
            None
        );
    }

    /// While a fork still sits on its anchor there is nothing to replay, so a
    /// rebase would only move the branch to the base tip and leave the anchor
    /// behind. That is the one state where the rebase has to be refused.
    #[test]
    fn rebase_is_refused_only_while_the_fork_sits_on_its_anchor() {
        assert!(rebase_would_only_discard_anchor(
            Some("a4f2e1c"),
            Some("a4f2e1c")
        ));
        // Once the fork commits work of its own, the rebase has something to
        // carry forward.
        assert!(!rebase_would_only_discard_anchor(
            Some("b7d9e2f"),
            Some("a4f2e1c")
        ));
        // A task that was never forked keeps the plain catch-up rebase: a fresh
        // branch with no commits is allowed to fast-forward onto its base.
        assert!(!rebase_would_only_discard_anchor(Some("b7d9e2f"), None));
        assert!(!rebase_would_only_discard_anchor(None, Some("a4f2e1c")));
    }

    #[test]
    fn fork_title_numbers_repeated_forks() {
        assert_eq!(fork_title("retry policy"), "retry policy (2)");
        // Forking a fork continues the count rather than nesting suffixes.
        assert_eq!(fork_title("retry policy (2)"), "retry policy (3)");
        assert_eq!(fork_title("retry policy (9)"), "retry policy (10)");
        // A parenthetical that isn't a counter is left intact.
        assert_eq!(
            fork_title("retry policy (draft)"),
            "retry policy (draft) (2)"
        );
        assert_eq!(fork_title("  spaced  "), "spaced (2)");
    }

    #[test]
    fn prompt_title_is_the_first_line_the_user_wrote() {
        let prompt =
            "<context>\n<file path=\"src/main.rs\" />\n</context>\n\ntry the cache path\nmore";
        assert_eq!(prompt_title(prompt).as_deref(), Some("try the cache path"));
    }

    #[test]
    fn session_title_request_is_the_person_text_of_a_run_that_opens_a_session() {
        let prompt = "<context>\nfile: a.rs\n</context>\ntry the cache path\nand measure it";
        assert_eq!(
            session_title_request(true, prompt).as_deref(),
            Some("try the cache path\nand measure it")
        );
        assert_eq!(session_title_request(false, prompt), None);
    }

    #[test]
    fn prompt_title_is_none_without_user_text() {
        assert_eq!(prompt_title("  "), None);
        assert_eq!(
            prompt_title(
                "![img.png](.chro-context/img.png)\n<context>\n<file path=\"a\" />\n</context>"
            ),
            None
        );
    }

    #[test]
    fn infer_task_title_ignores_leading_context_block() {
        let prompt =
            "<context>\n<file path=\"src/main.rs\" />\n</context>\n\nfix the bug\nmore detail";
        assert_eq!(infer_task_title(prompt), "fix the bug");
    }

    #[test]
    fn infer_task_title_falls_back_when_prompt_only_has_context() {
        let prompt = "<context>\n<file path=\"src/main.rs\" />\n</context>";
        assert!(infer_task_title(prompt).starts_with("Session "));
    }

    #[test]
    fn infer_task_title_ignores_leading_skill_context_block() {
        let prompt = "<skills_context>\n<skill id=\"workspace:.agents/skills:release\" name=\"release\" />\n</skills_context>\n\nfix the release";
        assert_eq!(infer_task_title(prompt), "fix the release");
    }

    #[test]
    fn infer_task_title_ignores_context_and_skill_context_blocks() {
        let prompt = "<context>\n<file path=\"src/main.rs\" />\n</context>\n\n<skills_context>\n<skill id=\"workspace:.agents/skills:release\" name=\"release\" />\n</skills_context>\n\nfix the bug";
        assert_eq!(infer_task_title(prompt), "fix the bug");
    }

    #[test]
    fn infer_task_title_ignores_leading_images() {
        let prompt = "![img.png](.chro-context/img.png)\nfix the bug";
        assert_eq!(infer_task_title(prompt), "fix the bug");
    }

    #[test]
    fn infer_task_title_ignores_context_block_after_leading_image() {
        let prompt =
            "![img.png](.chro-context/img.png)\n<context>\n<file path=\"src/main.rs\" />\n</context>\nfix the bug";
        assert_eq!(infer_task_title(prompt), "fix the bug");
    }

    #[test]
    fn infer_task_title_falls_back_when_only_image_and_context() {
        let prompt = "![img.png](.chro-context/img.png)\n<context>\n<past_session task_id=\"abc\" />\n</context>";
        assert!(infer_task_title(prompt).starts_with("Session "));
    }

    #[test]
    fn infer_task_description_uses_remaining_text_after_title() {
        let prompt = "<context>\n<file path=\"src/main.rs\" />\n</context>\nfix the bug\nadd tests";
        assert_eq!(
            infer_task_description(prompt),
            Some("add tests".to_string())
        );
    }

    #[test]
    fn strip_display_skill_context_blocks_preserves_regular_context() {
        let prompt = "<context>\n<file path=\"src/main.rs\" />\n</context>\n\n<skills_context>\n<skill id=\"workspace:.agents/skills:release\" name=\"release\" />\n</skills_context>\n\nfix the bug";
        assert_eq!(
            strip_display_skill_context_blocks(prompt),
            "<context>\n<file path=\"src/main.rs\" />\n</context>\n\nfix the bug"
        );
    }

    #[test]
    fn strip_display_skill_context_blocks_removes_skill_only_prefix() {
        let prompt = "<skills_context>\n<skill id=\"workspace:.agents/skills:release\" name=\"release\" />\n</skills_context>\n\nfix the bug";
        assert_eq!(strip_display_skill_context_blocks(prompt), "fix the bug");
    }

    #[test]
    fn strip_display_skill_context_blocks_preserves_prompt_without_skill_context() {
        let prompt = "  <context>\n<file path=\"src/main.rs\" />\n</context>\n\nfix the bug";
        assert_eq!(strip_display_skill_context_blocks(prompt), prompt);
    }

    #[test]
    fn extract_session_id_prefers_latest_entry() {
        let entries = vec![
            LogEntry::Stdout("boot".to_string()),
            LogEntry::SessionId("session-1".to_string()),
            LogEntry::SessionId("session-2".to_string()),
            LogEntry::Finished,
        ];
        assert_eq!(
            extract_session_id_from_entries(&entries),
            Some("session-2".to_string())
        );
    }

    #[test]
    fn extract_session_id_none_when_missing() {
        let entries = vec![
            LogEntry::Stdout("boot".to_string()),
            LogEntry::Stderr("warn".to_string()),
            LogEntry::Finished,
        ];
        assert_eq!(extract_session_id_from_entries(&entries), None);
    }

    #[test]
    fn require_follow_up_resume_session_id_accepts_present_id() {
        assert_eq!(
            require_follow_up_resume_session_id(Some("session-1".to_string())).unwrap(),
            "session-1"
        );
    }

    #[test]
    fn require_follow_up_resume_session_id_rejects_missing_id() {
        assert!(matches!(
            require_follow_up_resume_session_id(None),
            Err(RuntimeError::BadRequest(message))
                if message == FOLLOW_UP_MISSING_SESSION_ID_ERROR
        ));
    }

    #[test]
    fn require_follow_up_resume_session_id_rejects_blank_id() {
        assert!(matches!(
            require_follow_up_resume_session_id(Some("   ".to_string())),
            Err(RuntimeError::BadRequest(message))
                if message == FOLLOW_UP_MISSING_SESSION_ID_ERROR
        ));
    }

    #[test]
    fn forces_local_mode_for_non_git_workspace_when_requested() {
        assert!(!resolve_use_worktree_mode(false, Some(true)));
    }

    #[test]
    fn defaults_to_worktree_mode_for_git_workspace() {
        assert!(resolve_use_worktree_mode(true, None));
    }

    #[test]
    fn respects_explicit_local_mode_for_git_workspace() {
        assert!(!resolve_use_worktree_mode(true, Some(false)));
    }

    #[test]
    fn scratch_chat_dir_nests_per_task_subfolder_under_root() {
        let root = Path::new("/tmp/chats");
        let dir = scratch_chat_dir(root, "Plan the launch", "1a2b3c4d");
        assert!(dir.starts_with(root));
        assert_ne!(dir, root);
        // The subfolder carries the slugified title so it is human-scannable.
        assert!(dir.to_string_lossy().contains("plan-the-launch"));
    }

    #[test]
    fn scratch_chat_dir_is_stable_per_task_and_distinct_across_tasks() {
        let root = Path::new("/tmp/chats");
        let a1 = scratch_chat_dir(root, "Plan the launch", "1a2b3c4d");
        let a2 = scratch_chat_dir(root, "Plan the launch", "1a2b3c4d");
        let b = scratch_chat_dir(root, "Plan the launch", "ffeeddcc");
        assert_eq!(a1, a2, "same task id must resolve to the same subfolder");
        assert_ne!(a1, b, "distinct task ids must not collide");
    }
}
