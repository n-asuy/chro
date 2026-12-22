//! `POST /parity/fixture`: write a parity fixture into a fresh profile.
//!
//! The parity suite materializes one checked-in fixture into throwaway
//! profiles and captures the same screens from each. Every id, slug,
//! timestamp and path is taken from the document, so importing it into two
//! fresh profiles yields the same rows (paths differ only by the profile
//! directory they are relative to).
//!
//! The document holds settled history, plus at most one run waiting for
//! an approval (`awaiting_approval`). Any other pending or running run, and
//! any other in-progress session, is rejected, because the next server start
//! fails them with the wall clock. The waiting run is stored Running with
//! its session active and recorded as held ([`TaskRun::hold`]): every
//! `parity-fixture` server starts it at startup, before the orphan sweep,
//! under a [`HeldRun`] driver that runs no agent. Its live log starts with
//! the run's logged conversation, replayed as for a finished run, so clients
//! following the run see it and every approval created for it, the way they
//! would for an agent's run. Approvals themselves are not
//! part of the document; the capture steps create them at run time.
//!
//! Compiled only with the `parity-fixture` feature, which builds without
//! debug assertions refuse (see the crate root).

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path};

use axum::{extract::State, routing::post, Json, Router};
use chrono::{DateTime, Utc};
use db::{
    models::{AgentProfile, ProjectRecord, TaskRecord, TaskRun, TaskSession},
    types::{ArchiveReason, ExecutionMode, RunStatus, TaskStatus},
};
use local_runtime::LocalRuntime;
use local_runtime::RuntimeError;
use log_types::LogEntry;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{ApiError, AppState};

/// The only document format this server reads.
const FORMAT: u32 = 1;

pub(super) fn router() -> Router<AppState> {
    Router::new().route("/parity/fixture", post(import_fixture))
}

/// The fixture document. Unknown fields are rejected everywhere so a typo
/// cannot silently drop a value.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureDocument {
    format: u32,
    /// The fixture's frozen time; the default agent profile is created at it.
    clock: DateTime<Utc>,
    #[serde(default)]
    projects: Vec<FixtureProject>,
    /// Parents before their subtasks.
    #[serde(default)]
    tasks: Vec<FixtureTask>,
    #[serde(default)]
    runs: Vec<FixtureRun>,
    /// Handoff sources before the sessions handed off from them.
    #[serde(default)]
    sessions: Vec<FixtureSession>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureProject {
    id: Uuid,
    slug: String,
    name: String,
    /// Relative to the profile directory (the database's directory).
    repository: String,
    badge_color: Option<String>,
    setup_script: Option<String>,
    dev_script: Option<String>,
    cleanup_script: Option<String>,
    copy_files: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureTask {
    id: Uuid,
    slug: String,
    project_id: Uuid,
    parent_task_id: Option<Uuid>,
    title: String,
    description: Option<String>,
    prompt: Option<String>,
    status: TaskStatus,
    due_at: Option<DateTime<Utc>>,
    branch: Option<String>,
    /// Relative to the profile directory.
    worktree: Option<String>,
    #[serde(default)]
    worktree_deleted: bool,
    #[serde(default)]
    sort_order: i32,
    last_executor: Option<String>,
    last_summary: Option<String>,
    #[serde(default)]
    title_pinned: bool,
    note: Option<String>,
    icon: Option<String>,
    /// Set exactly when `status` is `cancelled` (archived).
    archived_at: Option<DateTime<Utc>>,
    /// Set exactly when `status` is `cancelled` (archived).
    archive_reason: Option<ArchiveReason>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureRun {
    id: Uuid,
    slug: String,
    task_id: Uuid,
    /// `completed`, `failed` or `cancelled`; `running` exactly when
    /// `awaiting_approval` is set.
    status: RunStatus,
    run_reason: Option<String>,
    executor_action: Option<String>,
    executor_action_type: Option<String>,
    executor_label: Option<String>,
    exit_code: Option<i32>,
    #[serde(default)]
    dropped: bool,
    before_head_commit: Option<String>,
    after_head_commit: Option<String>,
    branch_name: Option<String>,
    target_branch: Option<String>,
    /// Relative to the profile directory; the run's worktree.
    workspace: Option<String>,
    resume_session_id: Option<String>,
    #[serde(default)]
    worktree_deleted: bool,
    started_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    /// The run's execution log, one entry per line of its log file.
    #[serde(default)]
    log: Vec<LogEntry>,
    /// The run is still going and waits for an approval: at most one per
    /// document, `status` `running`, no `completed_at` or `exit_code`, its
    /// task `in_progress`, and exactly one session naming it, which becomes
    /// the task's active session.
    #[serde(default)]
    awaiting_approval: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureSession {
    id: Uuid,
    task_id: Uuid,
    /// A run of the same task.
    run_id: Option<Uuid>,
    external_session_id: Option<String>,
    prompt: Option<String>,
    summary: Option<String>,
    handoff_from_session_id: Option<Uuid>,
    worktree_commit: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct ImportReport {
    projects: usize,
    tasks: usize,
    runs: usize,
    sessions: usize,
    log_entries: usize,
}

/// The rows a document becomes, checked and ready to insert in order.
#[derive(Debug)]
struct ImportPlan {
    profile: AgentProfile,
    projects: Vec<ProjectRecord>,
    tasks: Vec<TaskRecord>,
    runs: Vec<(TaskRun, Vec<LogEntry>)>,
    sessions: Vec<TaskSession>,
    /// The run waiting for an approval, held open by the server.
    held_run: Option<Uuid>,
}

impl ImportPlan {
    /// Check the document and resolve its paths against `profile_dir`.
    fn new(document: FixtureDocument, profile_dir: &Path) -> Result<Self, String> {
        if document.format != FORMAT {
            return Err(format!(
                "fixture format {} is not supported (expected {FORMAT})",
                document.format
            ));
        }
        let mut project_ids = HashSet::new();
        let mut projects = Vec::with_capacity(document.projects.len());
        for project in document.projects {
            if !project_ids.insert(project.id) {
                return Err(format!("project {} appears twice", project.id));
            }
            let repository = resolve(profile_dir, &project.repository)?;
            projects.push(ProjectRecord {
                id: project.id,
                slug: Some(project.slug),
                name: project.name,
                git_repo_path: repository,
                setup_script: project.setup_script,
                dev_script: project.dev_script,
                cleanup_script: project.cleanup_script,
                copy_files: project.copy_files,
                badge_color: project.badge_color,
                created_at: project.created_at,
                updated_at: project.updated_at,
            });
        }

        let mut task_ids = HashSet::new();
        let mut tasks = Vec::with_capacity(document.tasks.len());
        for task in document.tasks {
            if !project_ids.contains(&task.project_id) {
                return Err(format!(
                    "task {} names unknown project {}",
                    task.id, task.project_id
                ));
            }
            if let Some(parent) = task.parent_task_id {
                if !task_ids.contains(&parent) {
                    return Err(format!(
                        "task {} names parent {parent}, which is not listed before it",
                        task.id
                    ));
                }
            }
            let archived = task.status == TaskStatus::Cancelled;
            if task.archived_at.is_some() != archived || task.archive_reason.is_some() != archived {
                return Err(format!(
                    "task {}: archived_at and archive_reason are set exactly when status is cancelled",
                    task.id
                ));
            }
            if !task_ids.insert(task.id) {
                return Err(format!("task {} appears twice", task.id));
            }
            let worktree_path = task
                .worktree
                .as_deref()
                .map(|worktree| resolve(profile_dir, worktree))
                .transpose()?;
            tasks.push(TaskRecord {
                id: task.id,
                slug: Some(task.slug),
                project_id: task.project_id,
                parent_task_id: task.parent_task_id,
                title: task.title,
                description: task.description,
                prompt: task.prompt,
                status: task.status,
                due_at: task.due_at,
                branch: task.branch,
                worktree_path,
                worktree_deleted: task.worktree_deleted,
                active_session_id: None,
                awaiting_input: false,
                created_at: task.created_at,
                updated_at: task.updated_at,
                sort_order: task.sort_order,
                last_executor: task.last_executor,
                last_summary: task.last_summary,
                title_pinned: task.title_pinned,
                forked_from_title: None,
                delegated_from_title: None,
                delegated_from_id: None,
                home_dir: None,
                note: task.note,
                icon: task.icon,
                archived_at: task.archived_at,
                merge_state: None,
                archive_reason: task.archive_reason,
            });
        }

        let mut run_tasks = HashMap::new();
        let mut runs = Vec::with_capacity(document.runs.len());
        let mut held: Option<(Uuid, Uuid)> = None;
        for run in document.runs {
            if !task_ids.contains(&run.task_id) {
                return Err(format!("run {} names unknown task {}", run.id, run.task_id));
            }
            if run.awaiting_approval {
                if held.is_some() {
                    return Err(format!(
                        "run {}: only one run may await an approval",
                        run.id
                    ));
                }
                if run.status != RunStatus::Running
                    || run.completed_at.is_some()
                    || run.exit_code.is_some()
                {
                    return Err(format!(
                        "run {} awaits an approval, so it is running with no completed_at or exit_code",
                        run.id
                    ));
                }
                held = Some((run.id, run.task_id));
            } else if matches!(run.status, RunStatus::Pending | RunStatus::Running) {
                return Err(format!(
                    "run {} is {:?}; a fixture holds finished runs only, apart from one awaiting_approval run",
                    run.id, run.status
                ));
            }
            if run_tasks.insert(run.id, run.task_id).is_some() {
                return Err(format!("run {} appears twice", run.id));
            }
            let workspace = run
                .workspace
                .as_deref()
                .map(|workspace| resolve(profile_dir, workspace))
                .transpose()?;
            if run.dropped {
                return Err(format!("run {}: dropped runs are not recorded", run.id));
            }
            let executor = run
                .executor_label
                .as_deref()
                .map(serde_json::from_str::<server_contract::ExecutorProfileId>)
                .transpose()
                .map_err(|err| format!("run {}: executor_label is not a profile: {err}", run.id))?;
            runs.push((
                TaskRun {
                    id: run.id,
                    slug: Some(run.slug),
                    task_id: run.task_id,
                    execution_mode: ExecutionMode::Local,
                    status: run.status,
                    run_reason: run.run_reason,
                    executor_action: run.executor_action,
                    executor_action_type: run.executor_action_type,
                    exit_code: run.exit_code,
                    before_head_commit: run.before_head_commit,
                    after_head_commit: run.after_head_commit,
                    branch_name: run.branch_name,
                    target_branch: run.target_branch,
                    container_ref: workspace.clone(),
                    workspace_path: workspace,
                    executor,
                    resume_session_id: run.resume_session_id,
                    worktree_deleted: run.worktree_deleted,
                    executor_job_id: None,
                    s3_prefix: None,
                    started_at: run.started_at,
                    completed_at: run.completed_at,
                    created_at: run.created_at,
                    updated_at: run.updated_at,
                    failure: None,
                    stop_requested_at: None,
                    retired: Default::default(),
                },
                run.log,
            ));
        }

        let held_task = held.map(|(_, task)| task);
        for task in &tasks {
            if (task.status == TaskStatus::InProgress) != (Some(task.id) == held_task) {
                return Err(format!(
                    "task {}: a task is in_progress exactly when its run awaits an approval",
                    task.id
                ));
            }
        }

        let profile = AgentProfile::default_desktop(document.clock);
        let mut session_ids = HashSet::new();
        let mut sessions = Vec::with_capacity(document.sessions.len());
        for session in document.sessions {
            if !task_ids.contains(&session.task_id) {
                return Err(format!(
                    "session {} names unknown task {}",
                    session.id, session.task_id
                ));
            }
            if let Some(run_id) = session.run_id {
                if run_tasks.get(&run_id) != Some(&session.task_id) {
                    return Err(format!(
                        "session {} names run {run_id}, which is not a run of task {}",
                        session.id, session.task_id
                    ));
                }
            }
            if let Some(source) = session.handoff_from_session_id {
                if !session_ids.contains(&source) {
                    return Err(format!(
                        "session {} hands off from {source}, which is not listed before it",
                        session.id
                    ));
                }
            }
            if !session_ids.insert(session.id) {
                return Err(format!("session {} appears twice", session.id));
            }
            sessions.push(TaskSession {
                id: session.id,
                task_id: session.task_id,
                task_run_id: session.run_id,
                agent_profile_id: profile.id,
                external_session_id: session.external_session_id,
                prompt: session.prompt,
                summary: session.summary,
                handoff_from_session_id: session.handoff_from_session_id,
                worktree_commit: session.worktree_commit,
                state_snapshot: None,
                created_at: session.created_at,
                updated_at: session.updated_at,
            });
        }

        if let Some((run_id, task_id)) = held {
            let mut waiting = sessions
                .iter()
                .filter(|session| session.task_run_id == Some(run_id));
            let (Some(session), None) = (waiting.next(), waiting.next()) else {
                return Err(format!(
                    "run {run_id} awaits an approval, so exactly one session names it"
                ));
            };
            let session_id = session.id;
            if let Some(task) = tasks.iter_mut().find(|task| task.id == task_id) {
                task.active_session_id = Some(session_id);
            }
        }

        Ok(Self {
            profile,
            projects,
            tasks,
            runs,
            sessions,
            held_run: held.map(|(run, _)| run),
        })
    }

    fn report(&self) -> ImportReport {
        ImportReport {
            projects: self.projects.len(),
            tasks: self.tasks.len(),
            runs: self.runs.len(),
            sessions: self.sessions.len(),
            log_entries: self.runs.iter().map(|(_, log)| log.len()).sum(),
        }
    }
}

/// `profile_dir` joined with a relative path that stays inside it.
fn resolve(profile_dir: &Path, relative: &str) -> Result<String, String> {
    let path = Path::new(relative);
    let inside = !relative.is_empty()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
    if !inside {
        return Err(format!(
            "path {relative:?} must be relative to the profile and stay inside it"
        ));
    }
    profile_dir
        .join(path)
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("profile path for {relative:?} is not UTF-8"))
}

async fn import_fixture(
    State(state): State<AppState>,
    Json(document): Json<FixtureDocument>,
) -> Result<Json<ImportReport>, ApiError> {
    let profile_dir = state.identity().database_dir();
    let plan = ImportPlan::new(document, profile_dir).map_err(ApiError::BadRequest)?;
    let pool = state.pool();
    if !ProjectRecord::list_all(pool).await?.is_empty()
        || !TaskRecord::list_all(pool).await?.is_empty()
    {
        return Err(ApiError::BadRequest(
            "a fixture is imported into a fresh profile only; this one already has projects or sessions"
                .to_string(),
        ));
    }

    let mut tx = db::begin_write(pool).await?;
    // A held task names its active session, which is inserted after it.
    sqlx::query("PRAGMA defer_foreign_keys = ON")
        .execute(&mut *tx)
        .await?;
    plan.profile.insert(&mut *tx).await?;
    for project in &plan.projects {
        project.insert(&mut *tx).await?;
    }
    for task in &plan.tasks {
        task.insert(&mut *tx).await?;
    }
    for (run, _) in &plan.runs {
        run.insert(&mut *tx).await?;
    }
    for session in &plan.sessions {
        session.insert(&mut *tx).await?;
    }
    if let Some(run_id) = plan.held_run {
        TaskRun::hold(&mut *tx, run_id).await?;
    }
    tx.commit().await?;

    // Logs go to the run log files first: once a run is held, appended
    // entries would go to its live store instead.
    for (run, log) in &plan.runs {
        state.runtime().append_logs(run.id, log).await?;
    }
    if let Some(run_id) = plan.held_run {
        hold(state.runtime(), run_id).await?;
    }
    Ok(Json(plan.report()))
}

/// Hold open every run a fixture recorded as held. Runs at startup before
/// the orphan sweep, which would otherwise fail them.
pub(crate) async fn hold_fixture_runs(runtime: &LocalRuntime) -> Result<(), RuntimeError> {
    for run_id in TaskRun::held_ids(runtime.db().pool()).await? {
        tracing::info!(%run_id, "holding fixture run open");
        hold(runtime, run_id).await?;
    }
    Ok(())
}

/// Start `run_id` under a [`HeldRun`] driver.
async fn hold(runtime: &LocalRuntime, run_id: Uuid) -> Result<(), RuntimeError> {
    let run = TaskRun::get(runtime.db().pool(), run_id).await?;
    let session_id: Uuid =
        sqlx::query_scalar("SELECT id FROM task_sessions WHERE task_run_id = ? LIMIT 1")
            .bind(run_id)
            .fetch_one(runtime.db().pool())
            .await?;
    let history = runtime.replay_run_log(run_id).await?;
    runtime
        .start_run_with(
            local_runtime::ExecutionStartParams {
                wake_reports: Vec::new(),
                task_run_id: run_id,
                executor_session_id: session_id,
                prompt: String::new(),
                workspace_path: run
                    .workspace_path
                    .map(std::path::PathBuf::from)
                    .unwrap_or_default(),
                resume_session_id: None,
                fork_session: false,
                session_title_request: None,
            },
            Box::new(HeldRun { history }),
        )
        .await
}

/// A run with no agent behind it: its live log starts with its replayed
/// conversation, and it stays running until it is stopped.
struct HeldRun {
    history: Vec<LogEntry>,
}

impl local_runtime::RunDriver for HeldRun {
    fn drive<'a>(
        &'a self,
        run: &'a local_runtime::RunContext,
    ) -> futures::future::BoxFuture<'a, local_runtime::RunEnd> {
        Box::pin(async move {
            for entry in &self.history {
                // The run has not finished; its clients must keep following.
                if !matches!(entry, LogEntry::Finished) {
                    run.log.store().push(entry.clone());
                }
            }
            run.stop.cancelled().await;
            local_runtime::RunEnd::reported(executors::RunOutcome::Cancelled)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn document(value: serde_json::Value) -> FixtureDocument {
        serde_json::from_value(value).unwrap()
    }

    fn minimal() -> serde_json::Value {
        json!({
            "format": 1,
            "clock": "2026-12-04T09:00:00Z",
            "projects": [{
                "id": "00000000-0000-4000-8000-000000000001",
                "slug": "p", "name": "P", "repository": "repo",
                "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-01T00:00:00Z"
            }],
            "tasks": [{
                "id": "00000000-0000-4000-8000-000000000011",
                "slug": "t", "project_id": "00000000-0000-4000-8000-000000000001",
                "title": "T", "status": "completed",
                "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-01T00:00:00Z"
            }],
            "runs": [{
                "id": "00000000-0000-4000-8000-000000000021",
                "slug": "r", "task_id": "00000000-0000-4000-8000-000000000011",
                "status": "completed",
                "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-01T00:00:00Z"
            }],
            "sessions": [{
                "id": "00000000-0000-4000-8000-000000000031",
                "task_id": "00000000-0000-4000-8000-000000000011",
                "run_id": "00000000-0000-4000-8000-000000000021",
                "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-01T00:00:00Z"
            }]
        })
    }

    fn rejection(value: serde_json::Value) -> String {
        ImportPlan::new(document(value), Path::new("/profile")).unwrap_err()
    }

    #[test]
    fn a_minimal_document_plans_one_row_of_each() {
        let plan = ImportPlan::new(document(minimal()), Path::new("/profile")).unwrap();
        assert_eq!(
            plan.report(),
            ImportReport {
                projects: 1,
                tasks: 1,
                runs: 1,
                sessions: 1,
                log_entries: 0
            }
        );
        assert_eq!(
            plan.projects[0].git_repo_path,
            Path::new("/profile").join("repo").to_str().unwrap()
        );
        assert_eq!(plan.sessions[0].agent_profile_id, plan.profile.id);
        assert_eq!(
            plan.profile.created_at.to_rfc3339(),
            "2026-12-04T09:00:00+00:00"
        );
    }

    #[test]
    fn paths_must_stay_inside_the_profile() {
        for path in ["", "../repo", "/abs/repo", "repo/../../x", "./repo"] {
            let mut value = minimal();
            value["projects"][0]["repository"] = json!(path);
            assert!(
                rejection(value).contains("relative to the profile"),
                "{path}"
            );
        }
        let mut nested = minimal();
        nested["projects"][0]["repository"] = json!("work/repo");
        assert!(ImportPlan::new(document(nested), Path::new("/profile")).is_ok());
    }

    #[test]
    fn unfinished_runs_are_rejected() {
        for status in ["pending", "running"] {
            let mut value = minimal();
            value["runs"][0]["status"] = json!(status);
            assert!(rejection(value).contains("finished runs only"), "{status}");
        }
    }

    /// `minimal()` with its only run waiting for an approval.
    fn awaiting() -> serde_json::Value {
        let mut value = minimal();
        value["tasks"][0]["status"] = json!("in_progress");
        value["runs"][0]["status"] = json!("running");
        value["runs"][0]["awaiting_approval"] = json!(true);
        value
    }

    #[test]
    fn a_run_awaiting_approval_is_held_with_its_session_active() {
        let plan = ImportPlan::new(document(awaiting()), Path::new("/profile")).unwrap();
        assert_eq!(plan.held_run, Some(plan.runs[0].0.id));
        assert_eq!(plan.runs[0].0.status, RunStatus::Running);
        assert_eq!(plan.tasks[0].active_session_id, Some(plan.sessions[0].id));

        let settled = ImportPlan::new(document(minimal()), Path::new("/profile")).unwrap();
        assert_eq!(settled.held_run, None);
        assert_eq!(settled.tasks[0].active_session_id, None);
    }

    #[test]
    fn a_run_awaiting_approval_must_be_open_alone_and_named_once() {
        let mut finished = awaiting();
        finished["runs"][0]["status"] = json!("completed");
        assert!(rejection(finished).contains("running with no completed_at"));

        let mut completed_at = awaiting();
        completed_at["runs"][0]["completed_at"] = json!("2026-12-01T00:00:00Z");
        assert!(rejection(completed_at).contains("running with no completed_at"));

        let mut settled_task = awaiting();
        settled_task["tasks"][0]["status"] = json!("completed");
        assert!(rejection(settled_task).contains("in_progress exactly when"));

        let mut stray_progress = minimal();
        stray_progress["tasks"][0]["status"] = json!("in_progress");
        assert!(rejection(stray_progress).contains("in_progress exactly when"));

        let mut two = awaiting();
        let mut second = two["runs"][0].clone();
        second["id"] = json!("00000000-0000-4000-8000-000000000022");
        two["runs"].as_array_mut().unwrap().push(second);
        assert!(rejection(two).contains("only one run may await"));

        let mut no_session = awaiting();
        no_session["sessions"][0]["run_id"] = serde_json::Value::Null;
        assert!(rejection(no_session).contains("exactly one session names it"));
    }

    #[test]
    fn archive_fields_follow_the_cancelled_status() {
        let mut archived_without_time = minimal();
        archived_without_time["tasks"][0]["status"] = json!("cancelled");
        assert!(rejection(archived_without_time).contains("exactly when status is cancelled"));

        let mut live_with_time = minimal();
        live_with_time["tasks"][0]["archived_at"] = json!("2026-12-02T00:00:00Z");
        live_with_time["tasks"][0]["archive_reason"] = json!("manual");
        assert!(rejection(live_with_time).contains("exactly when status is cancelled"));
    }

    #[test]
    fn references_must_resolve_in_document_order() {
        let mut unknown_project = minimal();
        unknown_project["tasks"][0]["project_id"] = json!("00000000-0000-4000-8000-000000000009");
        assert!(rejection(unknown_project).contains("unknown project"));

        let mut parent_after_child = minimal();
        parent_after_child["tasks"][0]["parent_task_id"] =
            json!("00000000-0000-4000-8000-000000000011");
        assert!(rejection(parent_after_child).contains("not listed before it"));

        let mut foreign_run = minimal();
        foreign_run["tasks"].as_array_mut().unwrap().push(json!({
            "id": "00000000-0000-4000-8000-000000000012",
            "slug": "u", "project_id": "00000000-0000-4000-8000-000000000001",
            "title": "U", "status": "completed",
            "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-01T00:00:00Z"
        }));
        foreign_run["sessions"][0]["task_id"] = json!("00000000-0000-4000-8000-000000000012");
        assert!(rejection(foreign_run).contains("not a run of task"));

        let mut duplicate = minimal();
        let task = duplicate["tasks"][0].clone();
        duplicate["tasks"].as_array_mut().unwrap().push(task);
        assert!(rejection(duplicate).contains("appears twice"));
    }

    #[test]
    fn unknown_fields_and_formats_are_rejected() {
        let mut typo = minimal();
        typo["tasks"][0]["titel"] = json!("x");
        assert!(serde_json::from_value::<FixtureDocument>(typo).is_err());

        let mut approvals = minimal();
        approvals["approvals"] = json!([]);
        assert!(serde_json::from_value::<FixtureDocument>(approvals).is_err());

        let mut future = minimal();
        future["format"] = json!(2);
        assert!(rejection(future).contains("not supported"));
    }
}
