use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use server_contract::{BaseCodingAgent, ExecutorProfileId};
use sqlx::{sqlite::SqliteRow, FromRow, Pool, Row, Sqlite};
use ts_rs::TS;
use uuid::Uuid;

use crate::slug::generate_slug;
use crate::types::{ArchiveReason, ExecutionMode, MergeStatus, RunPhase, RunStatus, TaskStatus};

/// A session's liveness as seen by whoever cleans up after its agents.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SessionActivity {
    /// The session was cancelled or its worktree reclaimed: nothing it started
    /// is wanted any more.
    pub closed: bool,
    /// A run of the session is queued or in progress.
    pub running: bool,
    /// Time since the session's latest run finished, or since it last changed
    /// when no run has finished.
    pub idle: std::time::Duration,
}

/// Task record (core entity)
///
/// Represents a task with its current state, references, and metadata.
/// This is the central entity in the Task-centric design.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow, TS)]
#[ts(export, export_to = "task-record.ts")]
pub struct TaskRecord {
    pub id: Uuid,
    pub slug: Option<String>,
    pub project_id: Uuid,
    pub parent_task_id: Option<Uuid>,
    pub title: String,
    pub description: Option<String>,
    #[serde(default, skip_serializing)]
    #[ts(skip)]
    pub prompt: Option<String>,
    pub status: TaskStatus,
    pub due_at: Option<DateTime<Utc>>,
    pub branch: Option<String>,
    /// Local execution only: worktree path for isolation
    pub worktree_path: Option<String>,
    pub worktree_deleted: bool,
    /// FK to current active session
    pub active_session_id: Option<Uuid>,
    /// Runtime flag: the agent is blocked on an AskUserQuestion approval and is
    /// waiting for the user to answer. Cleared when the question resolves or the
    /// active session ends. Denormalized runtime state mirroring
    /// `active_session_id`; never true while there is no active session.
    pub awaiting_input: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Position within a kanban column (lower = higher). 0 means unordered.
    pub sort_order: i32,
    /// Bare agent kind the task last ran with (e.g. "CLAUDE_CODE", "CODEX").
    /// Denormalized from the latest run's executor so UIs can show the agent
    /// logo without a per-task run lookup. `None` until the first run.
    pub last_executor: Option<String>,
    /// One-line outcome of the latest completed run, derived from the final
    /// assistant message at run-completion time. Denormalized like
    /// `last_executor` so list surfaces can show "what this session did"
    /// without a transcript lookup. `None` until a run completes.
    pub last_summary: Option<String>,
    /// True once a person chose the title (rename). An unpinned title is the
    /// first line of the prompt and is replaced by a title generated from the
    /// opening request when the first run starts; see `adopt_session_name`.
    pub title_pinned: bool,
    /// Title of the session this one was forked from, snapshotted at fork time.
    ///
    /// Read from the fork edge rather than stored on the row, but carried here
    /// so the session list can render provenance without a per-task lookup. A
    /// snapshot, not a live join to the source's current title: the source can
    /// be renamed or deleted without breaking this label.
    #[sqlx(default)]
    pub forked_from_title: Option<String>,
    /// Title of the task that delegated this one, snapshotted at delegation
    /// time. Same denormalization contract as `forked_from_title`, read from
    /// the delegate edge.
    #[sqlx(default)]
    pub delegated_from_title: Option<String>,
    /// Id of the task that delegated this one, read from the same delegate
    /// edge. Lets the session list count each task's delegated sessions that
    /// are still running without a per-task edge lookup. `None` once the
    /// delegating task is deleted (the edge's target is nulled).
    #[sqlx(default)]
    pub delegated_from_id: Option<Uuid>,
    #[serde(default)]
    pub home_dir: Option<String>,
    /// Short status line the session's agent or a person set ("fix
    /// implemented; running tests"). `None` until someone sets it.
    #[serde(default)]
    pub note: Option<String>,
    /// Name of the session's icon (one of the desktop's line icons), picked
    /// by the call that titles the session or chosen by a person. `None`
    /// until either happens; the desktop then draws a neutral default.
    pub icon: Option<String>,
    /// When the session was archived; `None` while it is not. Kept in step
    /// with `status` by `update_status`, so it is set exactly when the status
    /// is `cancelled`.
    pub archived_at: Option<DateTime<Utc>>,
    /// Where the session's latest merge stands: `Open` while its pull request
    /// is open, `Merged` once that pull request or a local merge landed,
    /// `None` otherwise. Denormalized from `task_merges` by every merge
    /// write (see [`TaskRecord::refresh_merge_state`]).
    #[sqlx(default)]
    pub merge_state: Option<MergeStatus>,
    /// Why the session was archived; set exactly while `status` is
    /// `cancelled`.
    #[sqlx(default)]
    pub archive_reason: Option<ArchiveReason>,
}

/// A durable identity survives checkout deletion, including legacy records
/// whose path was cleared while their branch and session still exist.
#[derive(Debug, Clone, FromRow)]
pub struct Worktree {
    pub id: i64,
    pub path: Option<String>,
    pub git_repo_path: String,
    pub branch: Option<String>,
    pub creator_task_id: Option<Uuid>,
    pub state: String,
}

#[derive(Debug, Clone, Copy)]
pub enum WorktreeDeletePolicy {
    Finished,
    Archived,
    Expired,
    Session(Uuid),
}

impl Worktree {
    pub async fn get(pool: &Pool<Sqlite>, path: &str) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as("SELECT * FROM worktrees WHERE path = ?")
            .bind(path)
            .fetch_optional(pool)
            .await
    }
    pub async fn list(pool: &Pool<Sqlite>) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as("SELECT * FROM worktrees")
            .fetch_all(pool)
            .await
    }
    pub async fn for_branch(
        pool: &Pool<Sqlite>,
        repo: &str,
        branch: &str,
    ) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as("SELECT * FROM worktrees WHERE git_repo_path = ? AND branch = ?")
            .bind(repo)
            .bind(branch)
            .fetch_optional(pool)
            .await
    }

    /// Claim a new identity, or register use by one of its recorded owners.
    pub async fn register_use(
        pool: &Pool<Sqlite>,
        path: &str,
        repo: &str,
        branch: &str,
        owner: Uuid,
        allow_create: bool,
    ) -> Result<bool, sqlx::Error> {
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        if allow_create {
            sqlx::query("INSERT OR IGNORE INTO worktrees(path, git_repo_path, branch, creator_task_id) VALUES(?, ?, ?, ?)")
                .bind(path).bind(repo).bind(branch).bind(owner).execute(&mut *tx).await?;
        }
        let matching: Option<i64> = sqlx::query_scalar(
            "SELECT id FROM worktrees w WHERE git_repo_path = ? AND (path = ? OR (path IS NULL AND branch = ?))
             AND (branch = ? OR branch IS NULL) AND state IN ('ready', 'deleted')
             AND (creator_task_id = ? OR EXISTS(SELECT 1 FROM worktree_sessions u WHERE u.worktree_id = w.id AND u.task_id = ?))")
            .bind(repo).bind(path).bind(branch).bind(branch).bind(owner).bind(owner).fetch_optional(&mut *tx).await?;
        if let Some(id) = matching {
            sqlx::query(
                "UPDATE worktrees SET path = ?, branch = ?, state = 'creating' WHERE id = ?",
            )
            .bind(path)
            .bind(branch)
            .bind(id)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT OR IGNORE INTO worktree_sessions(worktree_id, task_id) VALUES(?, ?)",
            )
            .bind(id)
            .bind(owner)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(matching.is_some())
    }

    pub async fn finish_create(pool: &Pool<Sqlite>, path: &str) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE worktrees SET state = 'ready' WHERE path = ? AND state = 'creating'")
            .bind(path)
            .execute(pool)
            .await
            .map(|_| ())
    }

    /// Reservation and liveness checks share a SQLite write transaction.
    pub async fn reserve_for_delete(
        pool: &Pool<Sqlite>,
        path: &str,
        policy: WorktreeDeletePolicy,
    ) -> Result<bool, sqlx::Error> {
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        let session_owner = match policy {
            WorktreeDeletePolicy::Session(owner) => Some(owner),
            _ => None,
        };
        let disqualifying = match policy {
            WorktreeDeletePolicy::Session(_) => "u.task_id != ?2",
            WorktreeDeletePolicy::Finished => "t.status NOT IN ('completed', 'failed', 'cancelled')",
            WorktreeDeletePolicy::Archived => "t.archived_at IS NULL",
            WorktreeDeletePolicy::Expired => "t.archived_at IS NOT NULL OR t.status = 'cancelled' OR COALESCE((SELECT MAX(datetime(r.completed_at)) FROM task_runs r WHERE r.task_id = t.id), datetime(t.updated_at)) >= datetime('now', '-72 hours')",
        };
        let reserved = sqlx::query(&format!(
            "UPDATE worktrees SET state = 'deleting' WHERE path = ?1 AND state = 'ready'
             AND EXISTS(SELECT 1 FROM worktree_sessions u WHERE u.worktree_id = worktrees.id)
             AND (?2 IS NULL OR EXISTS(SELECT 1 FROM worktree_sessions u WHERE u.worktree_id = worktrees.id AND u.task_id = ?2))
             AND NOT EXISTS(SELECT 1 FROM worktree_sessions u JOIN task_records t ON t.id = u.task_id
                            WHERE u.worktree_id = worktrees.id AND ({disqualifying}))
             AND NOT EXISTS(SELECT 1 FROM worktree_sessions u JOIN task_runs r ON r.task_id = u.task_id
                            WHERE u.worktree_id = worktrees.id AND r.status IN ('pending', 'running'))"))
            .bind(path).bind(session_owner).execute(&mut *tx).await?.rows_affected() == 1;
        tx.commit().await?;
        Ok(reserved)
    }

    pub async fn finish_delete(
        pool: &Pool<Sqlite>,
        path: &str,
        removed: bool,
    ) -> Result<(), sqlx::Error> {
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        if removed {
            sqlx::query("UPDATE task_runs SET worktree_deleted = 1, workspace_path = NULL WHERE workspace_path = ? OR container_ref = ?")
                .bind(path).bind(path).execute(&mut *tx).await?;
            sqlx::query("UPDATE task_records SET worktree_deleted = 1, worktree_path = NULL WHERE worktree_path = ?")
                .bind(path).execute(&mut *tx).await?;
        }
        // Keep the owners: the surviving branch still belongs to them.
        sqlx::query("UPDATE worktrees SET state = ? WHERE path = ? AND state = 'deleting'")
            .bind(if removed { "deleted" } else { "ready" })
            .bind(path)
            .execute(&mut *tx)
            .await?;
        tx.commit().await
    }
}

/// A worktree only archived sessions use, as the archive limit sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct ArchivedWorktree {
    pub path: String,
    pub git_repo_path: String,
    /// The latest archive among the sessions that use it.
    pub archived_at: DateTime<Utc>,
}

/// Selects every task column plus the fork and delegate edges' snapshot
/// labels and the delegating task's id.
///
/// `task_context_refs` is indexed on `task_id`, and a task has at most one
/// fork edge and one delegate edge, so this stays two indexed probes per row.
const SELECT_TASKS_WITH_FORK: &str =
    "SELECT t.*, f.label AS forked_from_title, d.label AS delegated_from_title, \
     d.target_task_id AS delegated_from_id \
     FROM task_records t \
     LEFT JOIN task_context_refs f ON f.task_id = t.id AND f.kind = 'fork' \
     LEFT JOIN task_context_refs d ON d.task_id = t.id AND d.kind = 'delegate'";

impl TaskRecord {
    /// Create a new task
    pub fn new(project_id: Uuid, title: impl Into<String>, description: Option<String>) -> Self {
        Self::new_with_prompt(project_id, title, description, None)
    }

    pub fn new_with_prompt(
        project_id: Uuid,
        title: impl Into<String>,
        description: Option<String>,
        prompt: Option<String>,
    ) -> Self {
        let now = Utc::now();
        let title = title.into();
        let description = normalize_optional_text(description);
        let prompt = normalize_prompt(prompt, &title, description.as_deref());
        Self {
            id: Uuid::new_v4(),
            slug: Some(generate_slug()),
            project_id,
            parent_task_id: None,
            title: title.clone(),
            description,
            prompt,
            status: TaskStatus::Pending,
            due_at: None,
            branch: None,
            worktree_path: None,
            home_dir: None,
            worktree_deleted: false,
            active_session_id: None,
            awaiting_input: false,
            created_at: now,
            updated_at: now,
            sort_order: 0,
            last_executor: None,
            last_summary: None,
            title_pinned: false,
            forked_from_title: None,
            delegated_from_title: None,
            delegated_from_id: None,
            note: None,
            icon: None,
            archived_at: None,
            merge_state: None,
            archive_reason: None,
        }
    }

    /// Create a new subtask
    pub fn new_subtask(
        project_id: Uuid,
        parent_task_id: Uuid,
        title: impl Into<String>,
        description: Option<String>,
    ) -> Self {
        let mut task = Self::new(project_id, title, description);
        task.parent_task_id = Some(parent_task_id);
        task
    }

    /// Fetch a task by id, returning a row-not-found error if missing.
    pub async fn get(pool: &Pool<Sqlite>, task_id: Uuid) -> Result<Self, sqlx::Error> {
        sqlx::query_as::<_, Self>(&format!("{SELECT_TASKS_WITH_FORK} WHERE t.id = ?"))
            .bind(task_id)
            .fetch_one(pool)
            .await
    }

    /// Persist the task record. Runtime state (`awaiting_input`) and the
    /// denormalized merge state start at their defaults; the fork and
    /// delegate labels live on context refs.
    pub async fn insert<'e, E>(&self, executor: E) -> Result<(), sqlx::Error>
    where
        E: sqlx::Executor<'e, Database = Sqlite>,
    {
        sqlx::query(
            "INSERT INTO task_records (id, slug, project_id, parent_task_id, title, description, prompt, status, due_at, branch, worktree_path, worktree_deleted, active_session_id, created_at, updated_at, sort_order, last_executor, last_summary, title_pinned, home_dir, note, icon, archived_at, archive_reason)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(self.id)
        .bind(&self.slug)
        .bind(self.project_id)
        .bind(self.parent_task_id)
        .bind(&self.title)
        .bind(&self.description)
        .bind(&self.prompt)
        .bind(self.status)
        .bind(self.due_at)
        .bind(&self.branch)
        .bind(&self.worktree_path)
        .bind(if self.worktree_deleted { 1 } else { 0 })
        .bind(self.active_session_id)
        .bind(self.created_at)
        .bind(self.updated_at)
        .bind(self.sort_order)
        .bind(&self.last_executor)
        .bind(&self.last_summary)
        .bind(self.title_pinned)
        .bind(&self.home_dir)
        .bind(&self.note)
        .bind(&self.icon)
        .bind(self.archived_at)
        .bind(self.archive_reason)
        .execute(executor)
        .await?;
        Ok(())
    }

    /// Fetch a task by UUID.
    pub async fn find_by_id(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(&format!("{SELECT_TASKS_WITH_FORK} WHERE t.id = ?"))
            .bind(task_id)
            .fetch_optional(pool)
            .await
    }

    /// Fetch a task by slug.
    pub async fn find_by_slug(
        pool: &Pool<Sqlite>,
        slug: &str,
    ) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(&format!("{SELECT_TASKS_WITH_FORK} WHERE t.slug = ?"))
            .bind(slug)
            .fetch_optional(pool)
            .await
    }

    /// Fetch a task by either UUID string or slug.
    pub async fn get_by_identifier(
        pool: &Pool<Sqlite>,
        identifier: &str,
    ) -> Result<Self, sqlx::Error> {
        if let Ok(uuid) = Uuid::parse_str(identifier) {
            return Self::get(pool, uuid).await;
        }
        Self::find_by_slug(pool, identifier)
            .await?
            .ok_or(sqlx::Error::RowNotFound)
    }

    /// Return all tasks currently stored.
    pub async fn list_all(pool: &Pool<Sqlite>) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(SELECT_TASKS_WITH_FORK)
            .fetch_all(pool)
            .await
    }

    /// Every session that is not archived: the sidebar's list. Archived
    /// sessions are read a page at a time instead, so this stays the size of
    /// the live work however long the history grows.
    pub async fn list_live(pool: &Pool<Sqlite>) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(&format!("{SELECT_TASKS_WITH_FORK} WHERE t.status != ?"))
            .bind(super::session_list::ARCHIVED_STATUS)
            .fetch_all(pool)
            .await
    }

    /// Archiving a session is setting it to the archived status.
    pub fn is_archived(&self) -> bool {
        self.status == super::session_list::ARCHIVED_STATUS
    }

    /// Return all tasks for a project, ordered by sort_order ascending
    /// (with fallback to updated_at descending for sort_order = 0).
    pub async fn list_by_project(
        pool: &Pool<Sqlite>,
        project_id: Uuid,
    ) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(&format!(
            "{SELECT_TASKS_WITH_FORK} WHERE t.project_id = ? ORDER BY t.sort_order ASC, t.updated_at DESC"
        ))
        .bind(project_id)
        .fetch_all(pool)
        .await
    }

    /// Update the `worktree_path` and `worktree_deleted` flags for a task.
    /// When `touch_timestamp` is false, `updated_at` remains unchanged.
    pub async fn update_worktree_state(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
        worktree_path: Option<String>,
        worktree_deleted: bool,
        touch_timestamp: bool,
    ) -> Result<(), sqlx::Error> {
        Self::persist_worktree_state(
            pool,
            task_id,
            worktree_path,
            worktree_deleted,
            touch_timestamp,
        )
        .await
    }

    /// Convenience helper to mark a task's worktree as deleted.
    pub async fn mark_worktree_deleted(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
        touch_timestamp: bool,
    ) -> Result<(), sqlx::Error> {
        Self::persist_worktree_state(pool, task_id, None, true, touch_timestamp).await
    }

    async fn persist_worktree_state(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
        worktree_path: Option<String>,
        worktree_deleted: bool,
        touch_timestamp: bool,
    ) -> Result<(), sqlx::Error> {
        if touch_timestamp {
            sqlx::query(
                "UPDATE task_records
                 SET worktree_path = ?, worktree_deleted = ?, updated_at = datetime('now')
                 WHERE id = ?",
            )
            .bind(worktree_path)
            .bind(if worktree_deleted { 1 } else { 0 })
            .bind(task_id)
            .execute(pool)
            .await?;
        } else {
            sqlx::query(
                "UPDATE task_records
                 SET worktree_path = ?, worktree_deleted = ?
                 WHERE id = ?",
            )
            .bind(worktree_path)
            .bind(if worktree_deleted { 1 } else { 0 })
            .bind(task_id)
            .execute(pool)
            .await?;
        }
        Ok(())
    }

    /// Update the git branch associated with the task.
    pub async fn update_branch(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
        branch: Option<String>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE task_records
             SET branch = ?, updated_at = datetime('now')
             WHERE id = ?",
        )
        .bind(branch)
        .bind(task_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Record the bare agent kind the task last ran with (e.g. "CLAUDE_CODE").
    /// Does not touch `updated_at`: this is run-derived metadata and must not
    /// re-order the task list on its own. The row write still fans out through
    /// the SQLite update hook so the tasks stream reflects it live.
    pub async fn set_last_executor(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
        executor: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE task_records SET last_executor = ? WHERE id = ?")
            .bind(executor)
            .bind(task_id)
            .execute(pool)
            .await?;
        Ok(())
    }

    /// Record the one-line outcome of the task's latest completed run. Like
    /// `set_last_executor`, this deliberately does not touch `updated_at`:
    /// run-derived metadata must not re-order the task list. The row write
    /// still fans out through the SQLite update hook so the tasks stream
    /// reflects it live.
    pub async fn set_last_summary(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
        summary: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE task_records SET last_summary = ? WHERE id = ?")
            .bind(summary)
            .bind(task_id)
            .execute(pool)
            .await?;
        Ok(())
    }

    /// Preserve an explicit address, including root, when concurrent runs finish.
    pub async fn set_home_dir(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
        home_dir: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE task_records SET home_dir = ? WHERE id = ? AND home_dir IS NULL")
            .bind(home_dir)
            .bind(task_id)
            .execute(pool)
            .await?;
        Ok(())
    }

    /// Set or clear (`None`) the session's status line.
    pub async fn set_note(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
        note: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE task_records SET note = ?, updated_at = datetime('now') WHERE id = ?")
            .bind(note)
            .bind(task_id)
            .execute(pool)
            .await?;
        Ok(())
    }

    /// Tasks of a project addressed to exactly `home_dir`, most recent first.
    pub async fn list_by_home_dir(
        pool: &Pool<Sqlite>,
        project_id: Uuid,
        home_dir: &str,
    ) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(&format!(
            "{SELECT_TASKS_WITH_FORK} WHERE t.project_id = ? AND t.home_dir = ? ORDER BY t.updated_at DESC"
        ))
        .bind(project_id)
        .bind(home_dir)
        .fetch_all(pool)
        .await
    }

    /// Toggle the `awaiting_input` flag for a task.
    ///
    /// Set when an AskUserQuestion approval becomes pending and cleared when it
    /// resolves, so the task list / inbox can show a "waiting" indicator instead
    /// of the running spinner. Like `set_last_executor`, this deliberately does
    /// not touch `updated_at`: a question appearing must not re-order the task
    /// list. The row write still fans out through the SQLite update hook so the
    /// tasks stream reflects it live.
    pub async fn set_awaiting_input(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
        awaiting: bool,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE task_records SET awaiting_input = ? WHERE id = ?")
            .bind(awaiting)
            .bind(task_id)
            .execute(pool)
            .await?;
        Ok(())
    }

    /// Worktrees whose owners have all been inactive for at least 72 hours.
    pub async fn find_expired_worktrees(
        pool: &Pool<Sqlite>,
    ) -> Result<Vec<(String, String)>, sqlx::Error> {
        sqlx::query_as(
            "SELECT w.path, w.git_repo_path FROM worktrees w
             JOIN worktree_sessions u ON u.worktree_id = w.id
             JOIN task_records t ON t.id = u.task_id WHERE w.state = 'ready' AND w.path IS NOT NULL
             GROUP BY w.path
             HAVING MAX(t.archived_at IS NOT NULL OR t.status = 'cancelled') = 0
             AND NOT EXISTS(SELECT 1 FROM worktree_sessions owners JOIN task_runs r ON r.task_id = owners.task_id
                            WHERE owners.worktree_id = w.id AND r.status IN ('pending', 'running'))
             AND MAX(COALESCE((SELECT MAX(datetime(r.completed_at)) FROM task_runs r WHERE r.task_id = t.id), datetime(t.updated_at))) < datetime('now', '-72 hours')
             ORDER BY MAX(t.updated_at)")
            .fetch_all(pool).await
    }

    /// Recorded worktrees owned exclusively by this session.
    pub async fn exclusive_worktree_paths(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
    ) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT w.path FROM worktree_sessions u JOIN worktrees w ON w.id = u.worktree_id
             WHERE w.state = 'ready' AND w.path IS NOT NULL GROUP BY w.id
             HAVING MAX(u.task_id = ?1) = 1 AND MIN(u.task_id = ?1) = 1 ORDER BY 1",
        )
        .bind(task_id)
        .fetch_all(pool)
        .await
    }

    /// Every worktree this session has registered use of.
    pub async fn worktree_paths_used_by(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
    ) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT w.path FROM worktree_sessions u JOIN worktrees w ON w.id = u.worktree_id
             WHERE u.task_id = ? AND w.state = 'ready' AND w.path IS NOT NULL ORDER BY 1",
        )
        .bind(task_id)
        .fetch_all(pool)
        .await
    }

    /// Only archived owners, with no queued or running run. Oldest first.
    pub async fn archived_worktrees(
        pool: &Pool<Sqlite>,
    ) -> Result<Vec<ArchivedWorktree>, sqlx::Error> {
        sqlx::query_as::<_, (String, String, DateTime<Utc>)>(
            "SELECT w.path, w.git_repo_path, MAX(datetime(t.archived_at))
             FROM worktrees w JOIN worktree_sessions u ON u.worktree_id = w.id
             JOIN task_records t ON t.id = u.task_id WHERE w.state = 'ready' AND w.path IS NOT NULL
             GROUP BY w.path HAVING MIN(t.archived_at IS NOT NULL) = 1
             AND NOT EXISTS(SELECT 1 FROM worktree_sessions owners JOIN task_runs r ON r.task_id = owners.task_id
                            WHERE owners.worktree_id = w.id AND r.status IN ('pending', 'running'))
             ORDER BY MAX(datetime(t.archived_at)), w.path")
            .fetch_all(pool).await.map(|rows| rows.into_iter().map(|(path, git_repo_path, archived_at)| ArchivedWorktree { path, git_repo_path, archived_at }).collect())
    }

    /// What the session named `key` (its slug, or its id when it has none; the
    /// value agents receive as `CHRO_SESSION`) is doing now, for deciding
    /// whether processes its agents left behind may still be wanted.
    ///
    /// `None` means no such session exists any more.
    pub async fn find_session_activity(
        pool: &Pool<Sqlite>,
        key: &str,
    ) -> Result<Option<SessionActivity>, sqlx::Error> {
        let id = Uuid::parse_str(key).ok();
        let row = sqlx::query_as::<_, (bool, bool, f64)>(
            r#"
            SELECT
                t.status = 'cancelled' OR t.worktree_deleted = 1,
                COALESCE(MAX(run.status IN ('pending', 'running')), 0),
                MAX(0.0, (julianday('now') - julianday(
                    COALESCE(MAX(datetime(run.completed_at)), datetime(t.updated_at))
                )) * 86400.0)
            FROM task_records t
            LEFT JOIN task_runs run ON run.task_id = t.id
            WHERE t.slug = ?1 OR t.id = ?2
            GROUP BY t.id
            LIMIT 1
            "#,
        )
        .bind(key)
        .bind(id)
        .fetch_optional(pool)
        .await?;
        Ok(row.map(|(closed, running, idle_seconds)| SessionActivity {
            closed,
            running,
            idle: std::time::Duration::from_secs_f64(idle_seconds),
        }))
    }

    /// Update the status of a task record.
    ///
    /// Archiving is the `cancelled` status, so this is also where `archived_at`
    /// and `archive_reason` are kept: entering `cancelled` records the time
    /// and, unless one is already recorded, [`ArchiveReason::Manual`]
    /// (re-archiving keeps the first of both); leaving it clears both.
    pub async fn update_status(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
        status: TaskStatus,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE task_records
             SET status = ?1,
                 archived_at = CASE WHEN ?1 = 'cancelled'
                     THEN COALESCE(archived_at, datetime('now'))
                     ELSE NULL END,
                 archive_reason = CASE WHEN ?1 = 'cancelled'
                     THEN COALESCE(archive_reason, ?3)
                     ELSE NULL END,
                 updated_at = datetime('now')
             WHERE id = ?2",
        )
        .bind(status)
        .bind(task_id)
        .bind(ArchiveReason::Manual)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Archive the session (status `cancelled`) and record why, in one write,
    /// so every reader that sees the archive also sees its reason.
    pub async fn archive(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
        reason: ArchiveReason,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE task_records
             SET status = ?1,
                 archived_at = COALESCE(archived_at, datetime('now')),
                 archive_reason = ?2,
                 updated_at = datetime('now')
             WHERE id = ?3",
        )
        .bind(TaskStatus::Cancelled)
        .bind(reason)
        .bind(task_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Recompute `merge_state` from the session's latest merge record that
    /// was not reverted. Every `task_merges` write calls this in the same
    /// transaction.
    pub async fn refresh_merge_state<'e, E>(executor: E, task_id: Uuid) -> Result<(), sqlx::Error>
    where
        E: sqlx::Executor<'e, Database = Sqlite>,
    {
        sqlx::query(
            "UPDATE task_records
             SET merge_state = (
                 SELECT CASE
                     WHEN m.merge_type = 'direct' THEN 'merged'
                     WHEN m.pr_status IN ('open', 'merged') THEN m.pr_status
                 END
                 FROM task_merges m
                 WHERE m.task_id = task_records.id AND m.reverted_at IS NULL
                 ORDER BY m.created_at DESC, m.rowid DESC
                 LIMIT 1
             )
             WHERE id = ?",
        )
        .bind(task_id)
        .execute(executor)
        .await?;
        Ok(())
    }

    /// Whether a run of the session is queued or in progress.
    pub async fn has_active_run(pool: &Pool<Sqlite>, task_id: Uuid) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (
                 SELECT 1 FROM task_runs
                 WHERE task_id = ? AND status IN ('pending', 'running')
             )",
        )
        .bind(task_id)
        .fetch_one(pool)
        .await
    }

    /// Rename a task. A rename is a person's choice, so it pins the title
    /// against later session-title adoption.
    pub async fn update_title(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
        title: String,
        prompt: Option<String>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE task_records
             SET title = ?, title_pinned = 1, prompt = COALESCE(?, prompt), updated_at = datetime('now')
             WHERE id = ?",
        )
        .bind(title)
        .bind(prompt)
        .bind(task_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Replace the title of a task that has not run yet, provided it still
    /// reads `expected_title` (a rename in the meantime wins). The pin is left
    /// as it is.
    pub async fn retitle_unstarted(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
        expected_title: &str,
        title: &str,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE task_records
             SET title = ?, updated_at = datetime('now')
             WHERE id = ? AND title = ?
               AND NOT EXISTS (SELECT 1 FROM task_runs WHERE task_id = task_records.id)",
        )
        .bind(title)
        .bind(task_id)
        .bind(expected_title)
        .execute(pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Adopt the name generated for the session: replace an unpinned title
    /// with `title`, and give the session `icon` unless it already has one
    /// (a person's choice, or an earlier run's). Returns whether anything
    /// changed; a pinned or already-matching title is left alone.
    pub async fn adopt_session_name(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
        title: &str,
        icon: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        let titled = sqlx::query(
            "UPDATE task_records
             SET title = ?, updated_at = datetime('now')
             WHERE id = ? AND title_pinned = 0 AND title != ?",
        )
        .bind(title)
        .bind(task_id)
        .bind(title)
        .execute(pool)
        .await?
        .rows_affected();
        let iconed = match icon {
            // An icon is not activity: `updated_at` (the session's order and
            // its read state) stays as it is.
            Some(icon) => {
                sqlx::query("UPDATE task_records SET icon = ? WHERE id = ? AND icon IS NULL")
                    .bind(icon)
                    .bind(task_id)
                    .execute(pool)
                    .await?
                    .rows_affected()
            }
            None => 0,
        };
        Ok(titled + iconed > 0)
    }

    /// Set or clear the session's icon (a person's choice). Callers must
    /// pass a known icon name; `None` returns the session to the default.
    /// Not activity: `updated_at` (the session's order and read state) is
    /// left alone.
    pub async fn set_icon(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
        icon: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE task_records SET icon = ? WHERE id = ?")
            .bind(icon)
            .bind(task_id)
            .execute(pool)
            .await?;
        Ok(())
    }

    /// Batch-update sort_order for a list of task IDs.
    /// Each entry is (task_id, new_sort_order).
    pub async fn reorder(pool: &Pool<Sqlite>, updates: &[(Uuid, i32)]) -> Result<(), sqlx::Error> {
        let mut transaction = crate::begin_write(pool).await?;
        for (task_id, sort_order) in updates {
            sqlx::query(
                "UPDATE task_records SET sort_order = ?, updated_at = datetime('now') WHERE id = ?",
            )
            .bind(sort_order)
            .bind(task_id)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Permanently delete a task.
    ///
    /// Relies on the underlying schema's cascading foreign keys to remove
    /// dependent rows (task runs, sessions, merges, etc.).
    pub async fn delete(pool: &Pool<Sqlite>, task_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM task_records WHERE id = ?")
            .bind(task_id)
            .execute(pool)
            .await?;
        Ok(())
    }

    pub fn to_prompt(&self) -> String {
        if let Some(prompt) = self.prompt.as_deref().map(str::trim) {
            if !prompt.is_empty() {
                return prompt.to_string();
            }
        }

        legacy_prompt_from_parts(&self.title, self.description.as_deref())
            .unwrap_or_else(|| self.title.clone())
    }

    pub fn legacy_prompt(&self) -> Option<String> {
        legacy_prompt_from_parts(&self.title, self.description.as_deref())
    }

    pub fn prompt_matches_legacy(&self) -> bool {
        let prompt = match self.prompt.as_deref().map(str::trim) {
            Some(value) if !value.is_empty() => value,
            _ => return true,
        };
        match self.legacy_prompt() {
            Some(legacy) => legacy == prompt,
            None => false,
        }
    }
}

fn normalize_optional_text(text: Option<String>) -> Option<String> {
    text.and_then(|value| {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

fn legacy_prompt_from_parts(title: &str, description: Option<&str>) -> Option<String> {
    let trimmed_title = title.trim();

    if let Some(trimmed_description) = description.map(str::trim).filter(|value| !value.is_empty())
    {
        if let Some((context_block, trailing)) =
            domain_rules::prompt_markup::leading_context_block(trimmed_description)
        {
            let trailing = trailing.trim_start();
            if trailing.is_empty() {
                if is_generated_session_title(trimmed_title) {
                    return Some(context_block.to_string());
                }
                if trimmed_title.is_empty() {
                    return Some(context_block.to_string());
                }
                return Some(format!("{}\n{}", context_block, trimmed_title));
            }

            if trimmed_title.is_empty() {
                return Some(format!("{}\n{}", context_block, trailing));
            }
            return Some(format!(
                "{}\n{}\n{}",
                context_block, trimmed_title, trailing
            ));
        }

        if trimmed_title.is_empty() {
            return Some(trimmed_description.to_string());
        }
        return Some(format!("{}\n{}", trimmed_title, trimmed_description));
    }

    if trimmed_title.is_empty() {
        None
    } else {
        Some(trimmed_title.to_string())
    }
}

fn is_generated_session_title(title: &str) -> bool {
    let rest = match title.strip_prefix("Session ") {
        Some(value) => value,
        None => return false,
    };

    let bytes = rest.as_bytes();
    bytes.len() == 16
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b' '
        && bytes[13] == b':'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| matches!(index, 4 | 7 | 10 | 13) || byte.is_ascii_digit())
}

fn normalize_prompt(
    prompt: Option<String>,
    title: &str,
    description: Option<&str>,
) -> Option<String> {
    normalize_optional_text(prompt).or_else(|| legacy_prompt_from_parts(title, description))
}

/// `app_meta` key listing the runs held open (see [`TaskRun::hold`]), as a
/// JSON array of UUID strings.
const HELD_RUN_IDS_KEY: &str = "held_run_ids";

/// Task run (execution history)
///
/// Represents a single execution of a task. Multiple runs can exist per task.
/// Supports both local (worktree) and remote (Northflank Job) execution modes.
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export, export_to = "task-run.ts")]
pub struct TaskRun {
    pub id: Uuid,
    pub slug: Option<String>,
    pub task_id: Uuid,
    pub execution_mode: ExecutionMode,
    pub status: RunStatus,
    pub run_reason: Option<String>,
    pub executor_action: Option<String>,
    pub executor_action_type: Option<String>,
    /// The exit code of the agent's process, when it exited with one.
    pub exit_code: Option<i32>,
    pub before_head_commit: Option<String>,
    pub after_head_commit: Option<String>,
    pub branch_name: Option<String>,
    pub target_branch: Option<String>,
    pub container_ref: Option<String>,
    pub workspace_path: Option<String>,
    /// The agent and settings the run executes with. `None` when no agent
    /// chro knows is recorded; such a run cannot be continued. Sent as the
    /// JSON string `executor_label` shipped clients read.
    #[serde(rename = "executor_label", serialize_with = "serialize_executor_label")]
    #[ts(rename = "executor_label", type = "string | null")]
    pub executor: Option<ExecutorProfileId>,
    pub resume_session_id: Option<String>,
    pub worktree_deleted: bool,
    // Remote execution fields (nullable)
    pub executor_job_id: Option<String>,
    pub s3_prefix: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Why chro failed the run itself (it never started the agent, or lost
    /// it), shown as the conversation's last entry.
    pub failure: Option<String>,
    /// When a stop was requested. A running run with a stop request is
    /// stopping: it stays busy until its process is gone.
    pub stop_requested_at: Option<DateTime<Utc>>,
    /// Fields shipped clients still require (see [`RetiredRunFields`]).
    #[serde(flatten)]
    #[ts(skip)]
    pub retired: RetiredRunFields,
}

/// Fields of the upstream run record that no column backs any more, which
/// shipped clients still read on the wire: the flags are always `false`,
/// the storage locations always `null`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct RetiredRunFields {
    dropped: bool,
    logs_retrieval_failed: bool,
    logs_uri: Option<()>,
    summary_uri: Option<()>,
    diffs_prefix: Option<()>,
}

fn serialize_executor_label<S: serde::Serializer>(
    executor: &Option<ExecutorProfileId>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match executor {
        Some(profile) => {
            let label = serde_json::to_string(profile).map_err(serde::ser::Error::custom)?;
            serializer.serialize_some(&label)
        }
        None => serializer.serialize_none(),
    }
}

/// Columns holding a run's agent; see [`TaskRun::executor`].
fn executor_from_row(row: &SqliteRow) -> Result<Option<ExecutorProfileId>, sqlx::Error> {
    let Some(agent) = row.try_get::<Option<String>, _>("executor")? else {
        return Ok(None);
    };
    let Ok(executor) = agent.parse::<BaseCodingAgent>() else {
        tracing::warn!(%agent, "a run names an agent this build does not know");
        return Ok(None);
    };
    let text = |column: &str| row.try_get::<Option<String>, _>(column);
    let parsed = |column: &str| -> Result<Option<Value>, sqlx::Error> {
        Ok(text(column)?.map(Value::String))
    };
    Ok(Some(ExecutorProfileId {
        executor,
        variant: text("executor_variant")?,
        model: text("executor_model")?,
        reasoning_effort: parsed("executor_reasoning_effort")?
            .and_then(|value| serde_json::from_value(value).ok()),
        speed: parsed("executor_speed")?.and_then(|value| serde_json::from_value(value).ok()),
    }))
}

impl<'r> FromRow<'r, SqliteRow> for TaskRun {
    fn from_row(row: &'r SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            slug: row.try_get("slug")?,
            task_id: row.try_get("task_id")?,
            execution_mode: row.try_get("execution_mode")?,
            status: row.try_get("status")?,
            run_reason: row.try_get("run_reason")?,
            executor_action: row.try_get("executor_action")?,
            executor_action_type: row.try_get("executor_action_type")?,
            exit_code: row.try_get("exit_code")?,
            before_head_commit: row.try_get("before_head_commit")?,
            after_head_commit: row.try_get("after_head_commit")?,
            branch_name: row.try_get("branch_name")?,
            target_branch: row.try_get("target_branch")?,
            container_ref: row.try_get("container_ref")?,
            workspace_path: row.try_get("workspace_path")?,
            executor: executor_from_row(row)?,
            resume_session_id: row.try_get("resume_session_id")?,
            worktree_deleted: row.try_get("worktree_deleted")?,
            executor_job_id: row.try_get("executor_job_id")?,
            s3_prefix: row.try_get("s3_prefix")?,
            started_at: row.try_get("started_at")?,
            completed_at: row.try_get("completed_at")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            failure: row.try_get("failure")?,
            stop_requested_at: row.try_get("stop_requested_at")?,
            retired: RetiredRunFields::default(),
        })
    }
}

/// A run's agent as its typed columns store it.
struct ExecutorColumns {
    executor: Option<String>,
    variant: Option<String>,
    model: Option<String>,
    reasoning_effort: Option<String>,
    speed: Option<String>,
}

impl ExecutorColumns {
    fn of(profile: Option<&ExecutorProfileId>) -> Self {
        let text = |value: Option<Value>| match value {
            Some(Value::String(text)) => Some(text),
            _ => None,
        };
        Self {
            executor: profile.map(|profile| profile.executor.to_string()),
            variant: profile.and_then(|profile| profile.variant.clone()),
            model: profile.and_then(|profile| profile.model.clone()),
            reasoning_effort: text(
                profile
                    .and_then(|profile| profile.reasoning_effort.as_ref())
                    .and_then(|effort| serde_json::to_value(effort).ok()),
            ),
            speed: text(
                profile
                    .and_then(|profile| profile.speed)
                    .and_then(|speed| serde_json::to_value(speed).ok()),
            ),
        }
    }
}

/// Where a page of a task's runs begins, reading newest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunPageStart {
    /// At the newest run.
    Newest,
    /// At the run just older than this one.
    Before(Uuid),
    /// At this run itself.
    Through(Uuid),
}

/// Runs of one task, newest first, and whether older ones exist.
#[derive(Debug, Clone)]
pub struct RunPage {
    pub runs: Vec<TaskRun>,
    pub has_older: bool,
}

impl TaskRun {
    /// Create a new local execution run
    pub fn new_local(task_id: Uuid, run_reason: Option<String>) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4(),
            slug: Some(generate_slug()),
            task_id,
            execution_mode: ExecutionMode::Local,
            status: RunStatus::Pending,
            run_reason,
            executor_action: None,
            executor_action_type: None,
            exit_code: None,
            before_head_commit: None,
            after_head_commit: None,
            branch_name: None,
            target_branch: None,
            container_ref: None,
            workspace_path: None,
            executor: None,
            resume_session_id: None,
            worktree_deleted: false,
            executor_job_id: None,
            s3_prefix: None,
            started_at: None,
            completed_at: None,
            created_at: now,
            updated_at: now,
            failure: None,
            stop_requested_at: None,
            retired: RetiredRunFields::default(),
        }
    }

    /// Create a new remote execution run
    pub fn new_remote(task_id: Uuid, executor_job_id: String, run_reason: Option<String>) -> Self {
        let mut run = Self::new_local(task_id, run_reason);
        run.execution_mode = ExecutionMode::Remote;
        run.executor_job_id = Some(executor_job_id);
        run
    }

    /// Record that `run_id` is held open: Running with no agent behind it,
    /// so a starting runtime keeps it instead of failing it as orphaned.
    /// Only a parity fixture writes this. Kept in `app_meta`, like the
    /// general-project registry, so older binaries sharing the database keep
    /// booting.
    pub async fn hold<'e, E>(executor: E, run_id: Uuid) -> Result<(), sqlx::Error>
    where
        E: sqlx::Executor<'e, Database = Sqlite>,
    {
        sqlx::query(
            "INSERT INTO app_meta (key, value) VALUES (?1, json_array(?2))
             ON CONFLICT(key) DO UPDATE SET value = json_insert(value, '$[#]', ?2)
             WHERE NOT EXISTS (SELECT 1 FROM json_each(app_meta.value) WHERE json_each.value = ?2)",
        )
        .bind(HELD_RUN_IDS_KEY)
        .bind(run_id.to_string())
        .execute(executor)
        .await?;
        Ok(())
    }

    /// The runs recorded by [`TaskRun::hold`], in id order. Unparseable
    /// entries are ignored.
    pub async fn held_ids(pool: &Pool<Sqlite>) -> Result<Vec<Uuid>, sqlx::Error> {
        let raw = sqlx::query_scalar::<_, String>("SELECT value FROM app_meta WHERE key = ?")
            .bind(HELD_RUN_IDS_KEY)
            .fetch_optional(pool)
            .await?;
        let entries: Vec<String> = raw
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let mut ids: Vec<Uuid> = entries
            .iter()
            .filter_map(|entry| Uuid::parse_str(entry).ok())
            .collect();
        ids.sort();
        Ok(ids)
    }

    /// Fetch a task run by id.
    pub async fn get(pool: &Pool<Sqlite>, run_id: Uuid) -> Result<Self, sqlx::Error> {
        sqlx::query_as::<_, Self>("SELECT * FROM task_runs WHERE id = ?")
            .bind(run_id)
            .fetch_one(pool)
            .await
    }

    /// Record why chro failed the run itself. Written before the run turns
    /// terminal, so a replay that the terminal status lets the server cache
    /// already carries it.
    pub async fn record_failure(
        pool: &Pool<Sqlite>,
        run_id: Uuid,
        reason: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE task_runs SET failure = ? WHERE id = ?")
            .bind(reason)
            .bind(run_id)
            .execute(pool)
            .await
            .map(|_| ())
    }

    /// Persist the task run row.
    pub async fn insert<'e, E>(&self, executor: E) -> Result<(), sqlx::Error>
    where
        E: sqlx::Executor<'e, Database = Sqlite>,
    {
        let agent = ExecutorColumns::of(self.executor.as_ref());
        sqlx::query(
            "INSERT INTO task_runs (
                id, slug, task_id, execution_mode, status, run_reason, executor_action, executor_action_type,
                exit_code, before_head_commit, after_head_commit, executor_job_id, s3_prefix,
                started_at, completed_at, created_at, updated_at, branch_name, target_branch,
                container_ref, workspace_path, executor, executor_variant, executor_model,
                executor_reasoning_effort, executor_speed, resume_session_id, worktree_deleted,
                failure, stop_requested_at
            ) VALUES (
                ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?
            )",
        )
        .bind(self.id)
        .bind(&self.slug)
        .bind(self.task_id)
        .bind(self.execution_mode)
        .bind(self.status)
        .bind(self.run_reason.clone())
        .bind(self.executor_action.clone())
        .bind(self.executor_action_type.clone())
        .bind(self.exit_code)
        .bind(self.before_head_commit.clone())
        .bind(self.after_head_commit.clone())
        .bind(self.executor_job_id.clone())
        .bind(self.s3_prefix.clone())
        .bind(self.started_at)
        .bind(self.completed_at)
        .bind(self.created_at)
        .bind(self.updated_at)
        .bind(self.branch_name.clone())
        .bind(self.target_branch.clone())
        .bind(self.container_ref.clone())
        .bind(self.workspace_path.clone())
        .bind(agent.executor)
        .bind(agent.variant)
        .bind(agent.model)
        .bind(agent.reasoning_effort)
        .bind(agent.speed)
        .bind(self.resume_session_id.clone())
        .bind(self.worktree_deleted as i32)
        .bind(self.failure.clone())
        .bind(self.stop_requested_at)
        .execute(executor)
        .await?;

        Ok(())
    }

    /// The lifecycle phase the row records.
    pub fn phase(&self) -> RunPhase {
        RunPhase::of(self.status, self.stop_requested_at.is_some())
    }

    /// Fetch a run by UUID.
    pub async fn find_by_id(
        pool: &Pool<Sqlite>,
        run_id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>("SELECT * FROM task_runs WHERE id = ?")
            .bind(run_id)
            .fetch_optional(pool)
            .await
    }

    /// Fetch a run by slug.
    pub async fn find_by_slug(
        pool: &Pool<Sqlite>,
        slug: &str,
    ) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>("SELECT * FROM task_runs WHERE slug = ?")
            .bind(slug)
            .fetch_optional(pool)
            .await
    }

    /// Fetch a task run by either UUID string or slug.
    pub async fn get_by_identifier(
        pool: &Pool<Sqlite>,
        identifier: &str,
    ) -> Result<Self, sqlx::Error> {
        if let Ok(uuid) = Uuid::parse_str(identifier) {
            return Self::get(pool, uuid).await;
        }
        Self::find_by_slug(pool, identifier)
            .await?
            .ok_or(sqlx::Error::RowNotFound)
    }

    /// Return all runs.
    pub async fn list_all(pool: &Pool<Sqlite>) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>("SELECT * FROM task_runs")
            .fetch_all(pool)
            .await
    }

    /// Return all runs for a task, ordered by created_at DESC.
    pub async fn list_by_task_id(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
    ) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(
            "SELECT * FROM task_runs WHERE task_id = ? ORDER BY created_at DESC",
        )
        .bind(task_id)
        .fetch_all(pool)
        .await
    }

    /// One page of a task's runs, newest first (`created_at`, then id).
    ///
    /// `start` names where the page begins; a cursor run that is not one of
    /// the task's runs is `RowNotFound`. `has_older` says whether runs older
    /// than the page's last one exist.
    pub async fn list_page(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
        start: RunPageStart,
        limit: usize,
    ) -> Result<RunPage, sqlx::Error> {
        let (cursor, comparison) = match start {
            RunPageStart::Newest => (None, ""),
            RunPageStart::Before(run_id) => (Some(run_id), "<"),
            RunPageStart::Through(run_id) => (Some(run_id), "<="),
        };
        if let Some(run_id) = cursor {
            sqlx::query_scalar::<_, Uuid>("SELECT id FROM task_runs WHERE id = ? AND task_id = ?")
                .bind(run_id)
                .bind(task_id)
                .fetch_one(pool)
                .await?;
        }
        // Row values compare the stored text and id bytes, so the cursor
        // orders exactly as ORDER BY does whatever the timestamp format.
        let sql = match cursor {
            None => "SELECT * FROM task_runs WHERE task_id = ? \
                     ORDER BY created_at DESC, id DESC LIMIT ?"
                .to_string(),
            Some(_) => format!(
                "SELECT * FROM task_runs WHERE task_id = ? \
                 AND (created_at, id) {comparison} (SELECT created_at, id FROM task_runs WHERE id = ?) \
                 ORDER BY created_at DESC, id DESC LIMIT ?"
            ),
        };
        let fetch = i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX);
        let mut query = sqlx::query_as::<_, Self>(&sql).bind(task_id);
        if let Some(run_id) = cursor {
            query = query.bind(run_id);
        }
        let mut runs = query.bind(fetch).fetch_all(pool).await?;
        let has_older = runs.len() > limit;
        runs.truncate(limit);
        Ok(RunPage { runs, has_older })
    }

    /// Fetch the latest run for a project, if any.
    pub async fn latest_for_project(
        pool: &Pool<Sqlite>,
        project_id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        if let Some(run_id) = sqlx::query_scalar::<_, Uuid>(
            "SELECT tr.id AS run_id FROM task_runs tr
             JOIN task_records t ON tr.task_id = t.id
             WHERE t.project_id = ? AND tr.worktree_deleted = 0 AND tr.container_ref IS NOT NULL
             ORDER BY tr.updated_at DESC LIMIT 1",
        )
        .bind(project_id)
        .fetch_optional(pool)
        .await?
        {
            return Ok(Some(Self::get(pool, run_id).await?));
        }
        Ok(None)
    }

    /// Fetch the latest run for a task, if any.
    pub async fn latest_for_task(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        if let Some(run_id) = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM task_runs
             WHERE task_id = ? AND worktree_deleted = 0 AND container_ref IS NOT NULL
             ORDER BY updated_at DESC LIMIT 1",
        )
        .bind(task_id)
        .fetch_optional(pool)
        .await?
        {
            return Ok(Some(Self::get(pool, run_id).await?));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn directory_address_preserves_root_and_lists_exact_project_newest_first() {
        let temp = tempfile::tempdir().unwrap();
        let db = crate::DBService::new_with_path(temp.path().join("home.db"))
            .await
            .unwrap();
        let project = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO project_records (id, name, git_repo_path) VALUES (?, 'test', '/tmp')",
        )
        .bind(project)
        .execute(db.pool())
        .await
        .unwrap();
        let mut old = TaskRecord::new(project, "old", None);
        old.home_dir = Some("src".into());
        old.updated_at = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .unwrap()
            .into();
        old.insert(db.pool()).await.unwrap();
        let mut new = TaskRecord::new(project, "new", None);
        new.home_dir = Some("src".into());
        new.insert(db.pool()).await.unwrap();
        let mut nested = TaskRecord::new(project, "nested", None);
        nested.home_dir = Some("src/nested".into());
        nested.insert(db.pool()).await.unwrap();
        let mut root = TaskRecord::new(project, "root", None);
        root.home_dir = Some(String::new());
        root.insert(db.pool()).await.unwrap();
        let unaddressed = TaskRecord::new(project, "unaddressed", None);
        unaddressed.insert(db.pool()).await.unwrap();
        TaskRecord::set_home_dir(db.pool(), root.id, "other")
            .await
            .unwrap();
        assert_eq!(
            TaskRecord::get(db.pool(), root.id)
                .await
                .unwrap()
                .home_dir
                .as_deref(),
            Some("")
        );
        TaskRecord::set_home_dir(db.pool(), unaddressed.id, "src")
            .await
            .unwrap();
        TaskRecord::set_home_dir(db.pool(), unaddressed.id, "other")
            .await
            .unwrap();
        assert_eq!(
            TaskRecord::get(db.pool(), unaddressed.id)
                .await
                .unwrap()
                .home_dir
                .as_deref(),
            Some("src")
        );
        let homed = TaskRecord::list_by_home_dir(db.pool(), project, "src")
            .await
            .unwrap();
        assert_eq!(homed.len(), 3);
        assert_eq!(homed.last().unwrap().id, old.id);
        assert_eq!(
            TaskRecord::list_by_home_dir(db.pool(), project, "")
                .await
                .unwrap()[0]
                .id,
            root.id
        );
        assert!(
            TaskRecord::list_by_home_dir(db.pool(), Uuid::new_v4(), "src")
                .await
                .unwrap()
                .is_empty()
        );
    }

    use super::*;

    fn at(value: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(value).unwrap().into()
    }

    /// A task with `count` completed runs one minute apart (run `i` has id
    /// `100 + i`), and two runs sharing the newest timestamp.
    async fn task_with_runs(
        count: u128,
    ) -> (tempfile::TempDir, crate::DBService, Uuid, Vec<TaskRun>) {
        use crate::models::ProjectRecord;
        let temp = tempfile::tempdir().unwrap();
        let db = crate::DBService::new_with_path(temp.path().join("db.sqlite"))
            .await
            .unwrap();
        let project = ProjectRecord::new("Runs", "/profile/runs");
        project.insert(db.pool()).await.unwrap();
        let task = TaskRecord::new_with_prompt(project.id, "Runs", None, None);
        task.insert(db.pool()).await.unwrap();
        let mut runs = Vec::new();
        for index in 0..count {
            let mut run = TaskRun::new_local(task.id, None);
            run.id = Uuid::from_u128(100 + index);
            run.status = RunStatus::Completed;
            let minute = u32::try_from(index.min(count - 2)).unwrap();
            run.created_at = at(&format!("2026-12-01T10:{minute:02}:00Z"));
            run.insert(db.pool()).await.unwrap();
            runs.push(run);
        }
        (temp, db, task.id, runs)
    }

    fn ids(page: &RunPage) -> Vec<u128> {
        page.runs.iter().map(|run| run.id.as_u128() - 100).collect()
    }

    #[tokio::test]
    async fn run_pages_read_newest_first_and_continue_from_a_cursor() {
        let (_temp, db, task_id, _) = task_with_runs(7).await;
        let pool = db.pool();

        let newest = TaskRun::list_page(pool, task_id, RunPageStart::Newest, 3)
            .await
            .unwrap();
        // Runs 5 and 6 share a timestamp; the larger id reads first.
        assert_eq!(ids(&newest), [6, 5, 4]);
        assert!(newest.has_older);

        let older = TaskRun::list_page(pool, task_id, RunPageStart::Before(newest.runs[2].id), 3)
            .await
            .unwrap();
        assert_eq!(ids(&older), [3, 2, 1]);
        assert!(older.has_older);

        let tie = TaskRun::list_page(pool, task_id, RunPageStart::Before(newest.runs[0].id), 1)
            .await
            .unwrap();
        assert_eq!(ids(&tie), [5]);

        let last = TaskRun::list_page(pool, task_id, RunPageStart::Before(older.runs[2].id), 3)
            .await
            .unwrap();
        assert_eq!(ids(&last), [0]);
        assert!(!last.has_older);

        let through = TaskRun::list_page(pool, task_id, RunPageStart::Through(older.runs[0].id), 2)
            .await
            .unwrap();
        assert_eq!(ids(&through), [3, 2]);

        let exact = TaskRun::list_page(pool, task_id, RunPageStart::Newest, 7)
            .await
            .unwrap();
        assert_eq!(exact.runs.len(), 7);
        assert!(!exact.has_older);
    }

    #[tokio::test]
    async fn a_cursor_outside_the_task_is_not_found() {
        let (_temp, db, task_id, _) = task_with_runs(2).await;
        let error = TaskRun::list_page(db.pool(), task_id, RunPageStart::Before(Uuid::new_v4()), 3)
            .await
            .unwrap_err();
        assert!(matches!(error, sqlx::Error::RowNotFound));
    }

    #[tokio::test]
    async fn sessions_are_read_for_the_runs_of_a_page_only() {
        use crate::models::{AgentProfile, TaskSession};
        let (_temp, db, task_id, runs) = task_with_runs(3).await;
        let pool = db.pool();
        let profile = AgentProfile::default_desktop(at("2026-12-01T09:00:00Z"));
        profile.insert(pool).await.unwrap();
        for run in &runs {
            let mut session =
                TaskSession::new(task_id, profile.id, Some(format!("prompt {}", run.id)));
            session.task_run_id = Some(run.id);
            session.insert(pool).await.unwrap();
        }

        let sessions = TaskSession::list_by_run_ids(pool, task_id, &[runs[0].id, runs[2].id])
            .await
            .unwrap();
        let mut run_ids = sessions
            .iter()
            .filter_map(|session| session.task_run_id)
            .collect::<Vec<_>>();
        run_ids.sort();
        assert_eq!(run_ids, [runs[0].id, runs[2].id]);
        assert!(TaskSession::list_by_run_ids(pool, task_id, &[])
            .await
            .unwrap()
            .is_empty());
    }

    /// Every insert writes each column it is given, verbatim, and all of
    /// them run on one transaction so an import lands whole or not at all.
    #[tokio::test]
    async fn inserts_keep_given_ids_timestamps_and_columns_inside_one_transaction() {
        use crate::models::{AgentProfile, ProjectRecord, TaskSession};
        use crate::types::ArchiveReason;

        let temp = tempfile::tempdir().unwrap();
        let db = crate::DBService::new_with_path(temp.path().join("db.sqlite"))
            .await
            .unwrap();

        let mut project = ProjectRecord::new("Fixture", "/profile/repo");
        project.id = Uuid::from_u128(1);
        project.slug = Some("fixture".into());
        project.badge_color = Some("teal".into());
        project.created_at = at("2026-12-01T08:00:00Z");
        project.updated_at = project.created_at;

        let profile = AgentProfile::default_desktop(at("2026-12-04T09:00:00Z"));

        let mut task = TaskRecord::new_with_prompt(project.id, "Archived", None, None);
        task.id = Uuid::from_u128(11);
        task.slug = Some("archived".into());
        task.status = TaskStatus::Cancelled;
        task.note = Some("note".into());
        task.icon = Some("sparkle".into());
        task.archived_at = Some(at("2026-12-03T11:00:00Z"));
        task.archive_reason = Some(ArchiveReason::Manual);
        task.created_at = at("2026-12-03T10:00:00Z");
        task.updated_at = at("2026-12-03T11:00:00Z");

        let mut run = TaskRun::new_local(task.id, Some("desktop".into()));
        run.id = Uuid::from_u128(21);
        run.slug = Some("archived-1".into());
        run.status = RunStatus::Completed;
        run.completed_at = Some(at("2026-12-03T10:30:00Z"));
        run.created_at = at("2026-12-03T10:00:00Z");
        run.updated_at = at("2026-12-03T10:30:00Z");

        let mut session = TaskSession::new(task.id, profile.id, Some("prompt".into()));
        session.id = Uuid::from_u128(31);
        session.task_run_id = Some(run.id);
        session.external_session_id = Some("external".into());
        session.summary = Some("summary".into());
        session.created_at = at("2026-12-03T10:00:00Z");
        session.updated_at = at("2026-12-03T10:30:00Z");

        let insert_all = || async {
            let mut tx = db.pool().begin().await.unwrap();
            project.insert(&mut *tx).await.unwrap();
            profile.insert(&mut *tx).await.unwrap();
            task.insert(&mut *tx).await.unwrap();
            run.insert(&mut *tx).await.unwrap();
            session.insert(&mut *tx).await.unwrap();
            tx
        };

        insert_all().await.rollback().await.unwrap();
        assert!(ProjectRecord::list_all(db.pool()).await.unwrap().is_empty());

        insert_all().await.commit().await.unwrap();
        let stored_project = ProjectRecord::get(db.pool(), project.id).await.unwrap();
        assert_eq!(stored_project.slug.as_deref(), Some("fixture"));
        assert_eq!(stored_project.badge_color.as_deref(), Some("teal"));
        assert_eq!(stored_project.created_at, project.created_at);

        let stored_task = TaskRecord::get(db.pool(), task.id).await.unwrap();
        assert_eq!(stored_task.note.as_deref(), Some("note"));
        assert_eq!(stored_task.icon.as_deref(), Some("sparkle"));
        assert_eq!(stored_task.archived_at, task.archived_at);
        assert_eq!(stored_task.archive_reason, Some(ArchiveReason::Manual));
        assert_eq!(stored_task.updated_at, task.updated_at);

        let stored_run = TaskRun::get(db.pool(), run.id).await.unwrap();
        assert_eq!(stored_run.completed_at, run.completed_at);
        assert_eq!(stored_run.updated_at, run.updated_at);

        let stored_session = &TaskSession::list_by_task_id(db.pool(), task.id)
            .await
            .unwrap()[0];
        assert_eq!(stored_session.id, session.id);
        assert_eq!(stored_session.summary.as_deref(), Some("summary"));
        assert_eq!(stored_session.updated_at, session.updated_at);

        let profile_created: DateTime<Utc> =
            sqlx::query_scalar("SELECT created_at FROM agent_profiles WHERE id = ?")
                .bind(AgentProfile::DEFAULT_DESKTOP_ID)
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(profile_created, profile.created_at);
        assert_eq!(
            AgentProfile::ensure_default_desktop_profile(db.pool())
                .await
                .unwrap(),
            AgentProfile::DEFAULT_DESKTOP_ID
        );
    }

    #[tokio::test]
    async fn held_runs_are_recorded_once_each_inside_a_transaction() {
        let temp = tempfile::tempdir().unwrap();
        let db = crate::DBService::new_with_path(temp.path().join("db.sqlite"))
            .await
            .unwrap();
        assert!(TaskRun::held_ids(db.pool()).await.unwrap().is_empty());

        let (first, second) = (Uuid::from_u128(2), Uuid::from_u128(1));
        let mut tx = db.pool().begin().await.unwrap();
        TaskRun::hold(&mut *tx, first).await.unwrap();
        tx.rollback().await.unwrap();
        assert!(TaskRun::held_ids(db.pool()).await.unwrap().is_empty());

        for run in [first, second, first] {
            TaskRun::hold(db.pool(), run).await.unwrap();
        }
        assert_eq!(
            TaskRun::held_ids(db.pool()).await.unwrap(),
            vec![second, first]
        );
    }

    #[test]
    fn test_task_creation() {
        let project_id = Uuid::new_v4();
        let task = TaskRecord::new(project_id, "Test task", Some("Description".to_string()));
        assert_eq!(task.title, "Test task");
        assert_eq!(task.status, TaskStatus::Pending);
        assert_eq!(task.project_id, project_id);
    }

    #[test]
    fn test_subtask_creation() {
        let project_id = Uuid::new_v4();
        let parent_id = Uuid::new_v4();
        let task = TaskRecord::new_subtask(project_id, parent_id, "Subtask", None);
        assert_eq!(task.parent_task_id, Some(parent_id));
    }

    #[test]
    fn test_to_prompt_uses_stored_prompt_when_present() {
        let task = TaskRecord::new_with_prompt(
            Uuid::new_v4(),
            "fix the bug",
            Some("summary".to_string()),
            Some("<context>\n<file path=\"src/main.ts\" />\n</context>\nfix the bug".to_string()),
        );
        assert_eq!(
            task.to_prompt(),
            "<context>\n<file path=\"src/main.ts\" />\n</context>\nfix the bug"
        );
    }

    #[test]
    fn test_to_prompt_falls_back_to_legacy_prompt() {
        let task = TaskRecord::new(Uuid::new_v4(), "fix the bug", Some("add tests".to_string()));
        assert_eq!(task.to_prompt(), "fix the bug\nadd tests");
    }

    #[test]
    fn test_to_prompt_reconstructs_legacy_context_prompt() {
        let task = TaskRecord::new(
            Uuid::new_v4(),
            "fix the bug",
            Some("<context>\n<file path=\"src/main.ts\" />\n</context>\nadd tests".to_string()),
        );
        assert_eq!(
            task.to_prompt(),
            "<context>\n<file path=\"src/main.ts\" />\n</context>\nfix the bug\nadd tests"
        );
    }

    #[test]
    fn test_to_prompt_reconstructs_context_only_prompt_from_generated_title() {
        let task = TaskRecord::new(
            Uuid::new_v4(),
            "Session 2025-03-01 09:30",
            Some("<context>\n<file path=\"src/main.ts\" />\n</context>".to_string()),
        );
        assert_eq!(
            task.to_prompt(),
            "<context>\n<file path=\"src/main.ts\" />\n</context>"
        );
    }

    #[test]
    fn test_prompt_matches_legacy_when_prompt_is_derived() {
        let task = TaskRecord::new(Uuid::new_v4(), "fix the bug", Some("add tests".to_string()));
        assert!(task.prompt_matches_legacy());
    }

    #[test]
    fn test_prompt_matches_legacy_is_false_for_custom_prompt() {
        let task = TaskRecord::new_with_prompt(
            Uuid::new_v4(),
            "fix the bug",
            Some("add tests".to_string()),
            Some("<context>\n<file path=\"src/main.ts\" />\n</context>\nfix the bug".to_string()),
        );
        assert!(!task.prompt_matches_legacy());
    }

    async fn migrated_pool() -> Pool<Sqlite> {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        pool
    }

    async fn inserted_task(pool: &Pool<Sqlite>, title: &str, prompt: Option<&str>) -> TaskRecord {
        let project = crate::models::ProjectRecord::ensure_with_name_hint(pool, "/tmp/repo", None)
            .await
            .unwrap()
            .project;
        let task = TaskRecord::new_with_prompt(project.id, title, None, prompt.map(str::to_string));
        task.insert(pool).await.unwrap();
        task
    }

    #[tokio::test]
    async fn session_title_replaces_an_unpinned_title_once() {
        let pool = migrated_pool().await;
        let task = inserted_task(&pool, "fix the bug", Some("fix the bug")).await;
        assert!(!task.title_pinned);

        assert!(
            TaskRecord::adopt_session_name(&pool, task.id, "Login bug fix", None)
                .await
                .unwrap()
        );
        assert!(
            !TaskRecord::adopt_session_name(&pool, task.id, "Login bug fix", None)
                .await
                .unwrap(),
            "re-adopting the same title is a no-op"
        );
        let stored = TaskRecord::get(&pool, task.id).await.unwrap();
        assert_eq!(stored.title, "Login bug fix");
        assert!(!stored.title_pinned, "adoption is not a person's choice");
    }

    #[tokio::test]
    async fn the_generated_icon_is_adopted_only_while_the_session_has_none() {
        let pool = migrated_pool().await;
        let task = inserted_task(&pool, "fix the bug", Some("fix the bug")).await;
        assert!(task.icon.is_none());

        assert!(
            TaskRecord::adopt_session_name(&pool, task.id, "Login bug fix", Some("bug"))
                .await
                .unwrap()
        );
        assert_eq!(
            TaskRecord::get(&pool, task.id)
                .await
                .unwrap()
                .icon
                .as_deref(),
            Some("bug")
        );

        // A person's choice is never replaced by a later run's name.
        TaskRecord::set_icon(&pool, task.id, Some("rocket"))
            .await
            .unwrap();
        TaskRecord::adopt_session_name(&pool, task.id, "Login bug fix", Some("key"))
            .await
            .unwrap();
        assert_eq!(
            TaskRecord::get(&pool, task.id)
                .await
                .unwrap()
                .icon
                .as_deref(),
            Some("rocket")
        );

        // Clearing returns the session to the default.
        TaskRecord::set_icon(&pool, task.id, None).await.unwrap();
        assert!(TaskRecord::get(&pool, task.id)
            .await
            .unwrap()
            .icon
            .is_none());
    }

    #[tokio::test]
    async fn an_icon_is_not_activity() {
        let pool = migrated_pool().await;
        let task = inserted_task(&pool, "fix the bug", Some("fix the bug")).await;
        sqlx::query("UPDATE task_records SET updated_at = '2026-01-01T00:00:00Z' WHERE id = ?")
            .bind(task.id)
            .execute(&pool)
            .await
            .unwrap();
        let before = TaskRecord::get(&pool, task.id).await.unwrap().updated_at;

        TaskRecord::set_icon(&pool, task.id, Some("leaf"))
            .await
            .unwrap();
        // The title is pinned to the same value, so only the icon changes.
        TaskRecord::adopt_session_name(&pool, task.id, "fix the bug", Some("bug"))
            .await
            .unwrap();
        TaskRecord::set_icon(&pool, task.id, None).await.unwrap();
        TaskRecord::adopt_session_name(&pool, task.id, "fix the bug", Some("bug"))
            .await
            .unwrap();

        let after = TaskRecord::get(&pool, task.id).await.unwrap();
        assert_eq!(after.icon.as_deref(), Some("bug"));
        assert_eq!(after.updated_at, before);
    }

    #[tokio::test]
    async fn a_pinned_title_still_takes_the_generated_icon() {
        let pool = migrated_pool().await;
        let project = crate::models::ProjectRecord::ensure_with_name_hint(&pool, "/tmp/repo", None)
            .await
            .unwrap()
            .project;
        let mut task = TaskRecord::new_with_prompt(project.id, "Chosen name", None, None);
        task.title_pinned = true;
        task.insert(&pool).await.unwrap();
        assert!(
            TaskRecord::adopt_session_name(&pool, task.id, "Other", Some("leaf"))
                .await
                .unwrap()
        );
        let stored = TaskRecord::get(&pool, task.id).await.unwrap();
        assert_eq!(stored.title, "Chosen name");
        assert_eq!(stored.icon.as_deref(), Some("leaf"));
    }

    #[tokio::test]
    async fn a_task_inserted_pinned_keeps_its_title() {
        let pool = migrated_pool().await;
        let project = crate::models::ProjectRecord::ensure_with_name_hint(&pool, "/tmp/repo", None)
            .await
            .unwrap()
            .project;
        let mut task = TaskRecord::new_with_prompt(project.id, "source (2)", None, None);
        task.title_pinned = true;
        task.insert(&pool).await.unwrap();

        assert!(
            !TaskRecord::adopt_session_name(&pool, task.id, "Inherited from source", None)
                .await
                .unwrap()
        );
        assert_eq!(
            TaskRecord::get(&pool, task.id).await.unwrap().title,
            "source (2)"
        );
    }

    async fn inserted_pinned_task(pool: &Pool<Sqlite>, title: &str) -> TaskRecord {
        let project = crate::models::ProjectRecord::ensure_with_name_hint(pool, "/tmp/repo", None)
            .await
            .unwrap()
            .project;
        let mut task = TaskRecord::new_with_prompt(project.id, title, None, None);
        task.title_pinned = true;
        task.insert(pool).await.unwrap();
        task
    }

    #[tokio::test]
    async fn an_unstarted_task_takes_the_title_and_stays_pinned() {
        let pool = migrated_pool().await;
        let task = inserted_pinned_task(&pool, "source (2)").await;

        assert!(
            TaskRecord::retitle_unstarted(&pool, task.id, "source (2)", "try the cache path")
                .await
                .unwrap()
        );
        let stored = TaskRecord::get(&pool, task.id).await.unwrap();
        assert_eq!(stored.title, "try the cache path");
        assert!(
            stored.title_pinned,
            "later session titles must not replace it"
        );
    }

    /// A fork starts as "source (n)", takes the first line of its first
    /// prompt, and then the generated title like any other session.
    #[tokio::test]
    async fn a_fork_takes_its_first_prompt_and_then_the_generated_title() {
        let pool = migrated_pool().await;
        let project = crate::models::ProjectRecord::ensure_with_name_hint(&pool, "/tmp/repo", None)
            .await
            .unwrap()
            .project;
        let task = TaskRecord::new_with_prompt(project.id, "source (2)", None, None);
        task.insert(&pool).await.unwrap();

        assert!(
            TaskRecord::retitle_unstarted(&pool, task.id, "source (2)", "try the cache path")
                .await
                .unwrap()
        );
        assert!(
            TaskRecord::adopt_session_name(&pool, task.id, "Cache path experiment", None)
                .await
                .unwrap()
        );
        let stored = TaskRecord::get(&pool, task.id).await.unwrap();
        assert_eq!(stored.title, "Cache path experiment");
        assert!(!stored.title_pinned);
    }

    #[tokio::test]
    async fn retitle_unstarted_leaves_a_renamed_task_alone() {
        let pool = migrated_pool().await;
        let task = inserted_pinned_task(&pool, "source (2)").await;
        TaskRecord::update_title(&pool, task.id, "My name".to_string(), None)
            .await
            .unwrap();

        assert!(
            !TaskRecord::retitle_unstarted(&pool, task.id, "source (2)", "try the cache path")
                .await
                .unwrap()
        );
        assert_eq!(
            TaskRecord::get(&pool, task.id).await.unwrap().title,
            "My name"
        );
    }

    #[tokio::test]
    async fn retitle_unstarted_leaves_a_task_that_has_run_alone() {
        let pool = migrated_pool().await;
        let task = inserted_pinned_task(&pool, "source (2)").await;
        crate::models::TaskRun::new_local(task.id, Some("desktop".to_string()))
            .insert(&pool)
            .await
            .unwrap();

        assert!(
            !TaskRecord::retitle_unstarted(&pool, task.id, "source (2)", "try the cache path")
                .await
                .unwrap()
        );
        assert_eq!(
            TaskRecord::get(&pool, task.id).await.unwrap().title,
            "source (2)"
        );
    }

    #[tokio::test]
    async fn rename_pins_the_title_against_session_titles() {
        let pool = migrated_pool().await;
        let task = inserted_task(&pool, "fix the bug", Some("fix the bug")).await;

        TaskRecord::update_title(&pool, task.id, "My name".to_string(), None)
            .await
            .unwrap();
        assert!(
            !TaskRecord::adopt_session_name(&pool, task.id, "Login bug fix", None)
                .await
                .unwrap()
        );
        let stored = TaskRecord::get(&pool, task.id).await.unwrap();
        assert_eq!(stored.title, "My name");
        assert!(stored.title_pinned);
    }

    #[tokio::test]
    async fn title_pinned_backfill_pins_only_titles_a_person_typed() {
        const PINNED_MIGRATION: i64 = 20260917000001;
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let mut before = sqlx::migrate!("./migrations");
        before.migrations = before
            .migrations
            .iter()
            .filter(|migration| migration.version < PINNED_MIGRATION)
            .cloned()
            .collect();
        before.run(&pool).await.unwrap();

        let project = crate::models::ProjectRecord::ensure_with_name_hint(&pool, "/tmp/repo", None)
            .await
            .unwrap()
            .project;
        let rows = [
            (
                "inferred",
                "fix the bug",
                Some("<context/>\nfix the bug\nmore"),
            ),
            ("renamed", "Auth work", Some("fix the bug")),
            ("explicit", "Task 1234", None),
            ("fallback", "Session 2026-09-17 10:00", Some("<context/>")),
        ];
        for (_, title, prompt) in rows {
            sqlx::query(
                "INSERT INTO task_records (id, project_id, title, prompt, status, created_at, updated_at)
                 VALUES (?, ?, ?, ?, 'pending', datetime('now'), datetime('now'))",
            )
            .bind(Uuid::new_v4())
            .bind(project.id)
            .bind(title)
            .bind(prompt)
            .execute(&pool)
            .await
            .unwrap();
        }

        sqlx::migrate!("./migrations").run(&pool).await.unwrap();

        let pinned: Vec<(String, bool)> =
            sqlx::query_as("SELECT title, title_pinned FROM task_records ORDER BY title")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            pinned,
            vec![
                ("Auth work".to_string(), true),
                ("Session 2026-09-17 10:00".to_string(), false),
                ("Task 1234".to_string(), true),
                ("fix the bug".to_string(), false),
            ]
        );
    }

    #[test]
    fn test_local_run_creation() {
        let task_id = Uuid::new_v4();
        let run = TaskRun::new_local(task_id, Some("Initial run".to_string()));
        assert_eq!(run.execution_mode, ExecutionMode::Local);
        assert_eq!(run.status, RunStatus::Pending);
        assert!(run.executor_job_id.is_none());
    }

    #[test]
    fn test_remote_run_creation() {
        let task_id = Uuid::new_v4();
        let run = TaskRun::new_remote(task_id, "job-123".to_string(), None);
        assert_eq!(run.execution_mode, ExecutionMode::Remote);
        assert_eq!(run.executor_job_id, Some("job-123".to_string()));
    }

    fn codex_profile() -> ExecutorProfileId {
        ExecutorProfileId {
            executor: BaseCodingAgent::Codex,
            variant: None,
            model: Some("gpt-6-astra".to_string()),
            reasoning_effort: Some(server_contract::ReasoningEffort::High),
            speed: Some(server_contract::SpeedMode::Fast),
        }
    }

    async fn pool_with_task() -> (crate::DBService, Uuid, tempfile::TempDir) {
        let temp_dir = tempfile::tempdir().unwrap();
        let service = crate::DBService::new_with_path(temp_dir.path().join("runs.db"))
            .await
            .unwrap();
        let task = inserted_task(service.pool(), "agent", None).await;
        (service, task.id, temp_dir)
    }

    #[tokio::test]
    async fn a_runs_agent_round_trips_through_its_typed_columns() {
        let (db, task_id, _dir) = pool_with_task().await;
        let mut run = TaskRun::new_local(task_id, None);
        run.executor = Some(codex_profile());
        run.insert(db.pool()).await.unwrap();

        let stored = TaskRun::get(db.pool(), run.id).await.unwrap();
        assert_eq!(stored.executor, Some(codex_profile()));
        let columns: (String, String, String, String) = sqlx::query_as(
            "SELECT executor, executor_model, executor_reasoning_effort, executor_speed FROM task_runs WHERE id = ?",
        )
        .bind(run.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(
            columns,
            (
                "CODEX".to_string(),
                "gpt-6-astra".to_string(),
                "high".to_string(),
                "fast".to_string()
            )
        );
    }

    /// Shipped clients read the agent from `executor_label` (a JSON string)
    /// and the retired fields.
    #[test]
    fn a_run_is_sent_with_the_fields_shipped_clients_read() {
        let mut run = TaskRun::new_local(Uuid::new_v4(), None);
        run.executor = Some(codex_profile());
        let wire = serde_json::to_value(&run).unwrap();

        let label = wire["executor_label"].as_str().expect("a JSON string");
        let profile: ExecutorProfileId = serde_json::from_str(label).unwrap();
        assert_eq!(profile, codex_profile());
        assert_eq!(wire["dropped"], false);
        assert_eq!(wire["logs_retrieval_failed"], false);
        for location in ["logs_uri", "summary_uri", "diffs_prefix"] {
            assert_eq!(wire.get(location), Some(&Value::Null), "{location}");
        }
        assert!(wire.get("executor").is_none());
        assert_eq!(wire["stop_requested_at"], Value::Null);

        run.executor = None;
        assert_eq!(
            serde_json::to_value(&run).unwrap()["executor_label"],
            Value::Null
        );
    }

    #[test]
    fn a_running_run_with_a_stop_request_is_stopping() {
        let mut run = TaskRun::new_local(Uuid::new_v4(), None);
        run.status = RunStatus::Running;
        assert_eq!(run.phase(), RunPhase::Running);
        run.stop_requested_at = Some(Utc::now());
        assert_eq!(run.phase(), RunPhase::Stopping);
        assert_eq!(run.phase().status(), RunStatus::Running);
        run.status = RunStatus::Cancelled;
        assert_eq!(run.phase(), RunPhase::Cancelled);
    }

    /// The one-time migration reads every label form older builds wrote.
    #[tokio::test]
    async fn the_executor_label_migration_reads_every_label_form() {
        use sqlx::sqlite::SqlitePoolOptions;
        const LIFECYCLE: i64 = 20261211230001;
        let dir = tempfile::tempdir().unwrap();
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(dir.path().join("legacy.db"))
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();
        let migrator = sqlx::migrate!("./migrations");
        for migration in migrator.iter().filter(|m| m.version < LIFECYCLE) {
            sqlx::raw_sql(&migration.sql).execute(&pool).await.unwrap();
        }
        let task = inserted_task(&pool, "legacy", None).await;
        let labels = [
            r#"{"executor":"CODEX","model":"gpt-6","reasoning_effort":"high"}"#,
            r#"{"profile":"claude-code","variant":"PLAN"}"#,
            "codex",
            r#""GEMINI""#,
            "claude:plan",
            "agy",
            "something-else",
            "{not json",
        ];
        let mut ids = Vec::new();
        for label in labels {
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO task_runs (id, task_id, executor_label) VALUES (?, ?, ?)")
                .bind(id)
                .bind(task.id)
                .bind(label)
                .execute(&pool)
                .await
                .unwrap();
            ids.push(id);
        }
        let lifecycle = migrator.iter().find(|m| m.version == LIFECYCLE).unwrap();
        sqlx::raw_sql(&lifecycle.sql).execute(&pool).await.unwrap();

        let mut agents = Vec::new();
        for id in &ids {
            let row: (Option<String>, Option<String>, Option<String>, Option<String>) =
                sqlx::query_as(
                    "SELECT executor, executor_variant, executor_model, executor_reasoning_effort FROM task_runs WHERE id = ?",
                )
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
            agents.push(row);
        }
        let some = |text: &str| Some(text.to_string());
        assert_eq!(
            agents,
            vec![
                (some("CODEX"), None, some("gpt-6"), some("high")),
                (some("CLAUDE_CODE"), some("PLAN"), None, None),
                (some("CODEX"), None, None, None),
                (some("GEMINI"), None, None, None),
                (some("CLAUDE_CODE"), None, None, None),
                (some("ANTIGRAVITY"), None, None, None),
                (None, None, None, None),
                (None, None, None, None),
            ]
        );
    }

    #[tokio::test]
    async fn update_status_persists_changes() {
        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("status.db");
        let service = crate::DBService::new_with_path(&db_path).await.unwrap();

        let project_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO project_records (id, name, git_repo_path, created_at, updated_at)
             VALUES (?, 'proj', '/tmp', datetime('now'), datetime('now'))",
        )
        .bind(project_id)
        .execute(service.pool())
        .await
        .unwrap();

        let task_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO task_records (id, project_id, title, status, created_at, updated_at)
             VALUES (?, ?, 'task', 'pending', datetime('now'), datetime('now'))",
        )
        .bind(task_id)
        .bind(project_id)
        .execute(service.pool())
        .await
        .unwrap();

        TaskRecord::update_status(service.pool(), task_id, TaskStatus::Completed)
            .await
            .unwrap();

        let fetched = TaskRecord::find_by_id(service.pool(), task_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(fetched.status, TaskStatus::Completed);
    }

    #[tokio::test]
    async fn set_awaiting_input_toggles_without_reordering() {
        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("awaiting.db");
        let service = crate::DBService::new_with_path(&db_path).await.unwrap();

        let project_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO project_records (id, name, git_repo_path, created_at, updated_at)
             VALUES (?, 'proj', '/tmp', datetime('now'), datetime('now'))",
        )
        .bind(project_id)
        .execute(service.pool())
        .await
        .unwrap();

        let task_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO task_records (id, project_id, title, status, created_at, updated_at)
             VALUES (?, ?, 'task', 'pending', datetime('now'), datetime('now'))",
        )
        .bind(task_id)
        .bind(project_id)
        .execute(service.pool())
        .await
        .unwrap();

        // A freshly inserted task defaults to not waiting (column default).
        let fresh = TaskRecord::find_by_id(service.pool(), task_id)
            .await
            .unwrap()
            .unwrap();
        assert!(!fresh.awaiting_input);
        let baseline_updated_at = fresh.updated_at;

        // Marking the task as waiting on a user answer persists...
        TaskRecord::set_awaiting_input(service.pool(), task_id, true)
            .await
            .unwrap();
        let waiting = TaskRecord::find_by_id(service.pool(), task_id)
            .await
            .unwrap()
            .unwrap();
        assert!(waiting.awaiting_input);
        // ...but must not touch updated_at, or a question would reorder the
        // task list / inbox (which is sorted by recency).
        assert_eq!(
            waiting.updated_at, baseline_updated_at,
            "set_awaiting_input must not bump updated_at"
        );

        // Resolving the question clears the flag again.
        TaskRecord::set_awaiting_input(service.pool(), task_id, false)
            .await
            .unwrap();
        let cleared = TaskRecord::find_by_id(service.pool(), task_id)
            .await
            .unwrap()
            .unwrap();
        assert!(!cleared.awaiting_input);
        assert_eq!(
            cleared.updated_at, baseline_updated_at,
            "set_awaiting_input must not bump updated_at"
        );
    }

    #[tokio::test]
    async fn reorder_rolls_back_every_update_when_one_fails() {
        let temp_dir = tempfile::tempdir().unwrap();
        let service = crate::DBService::new_with_path(temp_dir.path().join("reorder.db"))
            .await
            .unwrap();
        let pool = service.pool();
        let project_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO project_records (id, name, git_repo_path) VALUES (?, 'proj', '/tmp/reorder')",
        )
        .bind(project_id)
        .execute(pool)
        .await
        .unwrap();

        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        for id in [first, second] {
            sqlx::query(
                "INSERT INTO task_records (id, project_id, title, sort_order) VALUES (?, ?, 'task', 0)",
            )
            .bind(id)
            .bind(project_id)
            .execute(pool)
            .await
            .unwrap();
        }
        sqlx::query(
            "CREATE TRIGGER fail_second_reorder BEFORE UPDATE OF sort_order ON task_records
             WHEN NEW.sort_order = 2 BEGIN SELECT RAISE(ABORT, 'forced reorder failure'); END",
        )
        .execute(pool)
        .await
        .unwrap();

        let result = TaskRecord::reorder(pool, &[(first, 1), (second, 2)]).await;
        assert!(result.is_err());

        let first_order: i32 =
            sqlx::query_scalar("SELECT sort_order FROM task_records WHERE id = ?")
                .bind(first)
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(first_order, 0, "the first update must be rolled back");
    }

    #[tokio::test]
    async fn worktrees_have_durable_owners_even_after_a_session_record_moves() {
        let pool = migrated_pool().await;
        let task = inserted_task(&pool, "owner", None).await;
        TaskRecord::update_worktree_state(&pool, task.id, Some("/tmp/owned".into()), false, false)
            .await
            .unwrap();
        TaskRecord::update_worktree_state(&pool, task.id, None, false, false)
            .await
            .unwrap();
        let owners: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM worktree_sessions u JOIN worktrees w ON w.id = u.worktree_id WHERE w.path = '/tmp/owned' AND task_id = ?")
            .bind(task.id).fetch_one(&pool).await.unwrap();
        assert_eq!(owners, 1);
    }

    #[tokio::test]
    async fn deletion_reservation_excludes_new_use_and_rechecks_busy_owners() {
        let pool = migrated_pool().await;
        let owner = task_in_worktree(&pool, "/tmp/reserved", Some(80)).await;
        assert!(!Worktree::reserve_for_delete(
            &pool,
            "/tmp/unknown",
            WorktreeDeletePolicy::Finished
        )
        .await
        .unwrap());
        assert!(!Worktree::reserve_for_delete(
            &pool,
            "/tmp/reserved",
            WorktreeDeletePolicy::Finished
        )
        .await
        .unwrap());
        archive(&pool, owner).await;
        assert!(Worktree::reserve_for_delete(
            &pool,
            "/tmp/reserved",
            WorktreeDeletePolicy::Archived
        )
        .await
        .unwrap());
        assert!(!Worktree::register_use(
            &pool,
            "/tmp/reserved",
            "/tmp/repo",
            "ch/old",
            owner,
            false
        )
        .await
        .unwrap());
        assert!(TaskRecord::update_status(&pool, owner, TaskStatus::Pending)
            .await
            .is_err());
        let visitor = inserted_task(&pool, "visitor", None).await;
        let mut run = TaskRun::new_local(visitor.id, None);
        run.workspace_path = Some("/tmp/reserved".into());
        assert!(run.insert(&pool).await.is_err());
        Worktree::finish_delete(&pool, "/tmp/reserved", false)
            .await
            .unwrap();
        TaskRecord::update_status(&pool, owner, TaskStatus::Pending)
            .await
            .unwrap();
        assert!(!Worktree::reserve_for_delete(
            &pool,
            "/tmp/reserved",
            WorktreeDeletePolicy::Archived
        )
        .await
        .unwrap());
    }

    #[tokio::test]
    async fn finishing_deletion_clears_metadata_and_keeps_the_branch_owner() {
        let pool = migrated_pool().await;
        let owner = task_in_worktree(&pool, "/tmp/finished", Some(80)).await;
        TaskRecord::update_branch(&pool, owner, Some("ch/finished".into()))
            .await
            .unwrap();
        sqlx::query("UPDATE task_runs SET branch_name = 'ch/finished' WHERE task_id = ?")
            .bind(owner)
            .execute(&pool)
            .await
            .unwrap();
        archive(&pool, owner).await;
        assert!(Worktree::reserve_for_delete(
            &pool,
            "/tmp/finished",
            WorktreeDeletePolicy::Archived
        )
        .await
        .unwrap());
        Worktree::finish_delete(&pool, "/tmp/finished", true)
            .await
            .unwrap();
        assert!(
            TaskRecord::get(&pool, owner)
                .await
                .unwrap()
                .worktree_deleted
        );
        assert!(Worktree::register_use(
            &pool,
            "/tmp/finished",
            "/tmp/repo",
            "ch/finished",
            owner,
            false
        )
        .await
        .unwrap());
    }

    #[tokio::test]
    async fn an_ownerless_reserved_worktree_still_rejects_new_users() {
        let pool = migrated_pool().await;
        let owner = task_in_worktree(&pool, "/tmp/orphan", Some(80)).await;
        TaskRecord::update_status(&pool, owner, TaskStatus::Completed)
            .await
            .unwrap();
        assert!(
            Worktree::reserve_for_delete(&pool, "/tmp/orphan", WorktreeDeletePolicy::Finished)
                .await
                .unwrap()
        );
        TaskRecord::delete(&pool, owner).await.unwrap();
        let visitor = inserted_task(&pool, "visitor", None).await;
        let mut run = TaskRun::new_local(visitor.id, None);
        run.workspace_path = Some("/tmp/orphan".into());
        assert!(run.insert(&pool).await.is_err());
        assert!(TaskRecord::update_worktree_state(
            &pool,
            visitor.id,
            Some("/tmp/orphan".into()),
            false,
            false
        )
        .await
        .is_err());
        Worktree::finish_delete(&pool, "/tmp/orphan", false)
            .await
            .unwrap();
        assert!(!Worktree::reserve_for_delete(
            &pool,
            "/tmp/orphan",
            WorktreeDeletePolicy::Finished
        )
        .await
        .unwrap());
    }

    #[tokio::test]
    async fn a_different_owner_cannot_adopt_a_recorded_branch() {
        let pool = migrated_pool().await;
        let owner = inserted_task(&pool, "owner", None).await;
        let visitor = inserted_task(&pool, "visitor", None).await;
        assert!(Worktree::register_use(
            &pool,
            "/tmp/identity",
            "/tmp/repo",
            "ch/legacy",
            owner.id,
            true
        )
        .await
        .unwrap());
        assert!(!Worktree::reserve_for_delete(
            &pool,
            "/tmp/identity",
            WorktreeDeletePolicy::Finished
        )
        .await
        .unwrap());
        Worktree::finish_create(&pool, "/tmp/identity")
            .await
            .unwrap();
        assert!(!Worktree::register_use(
            &pool,
            "/tmp/identity",
            "/tmp/repo",
            "ch/legacy",
            visitor.id,
            true
        )
        .await
        .unwrap());
        assert!(Worktree::register_use(
            &pool,
            "/tmp/identity",
            "/tmp/repo",
            "ch/legacy",
            owner.id,
            false
        )
        .await
        .unwrap());
    }

    #[tokio::test]
    async fn migration_backfills_legacy_paths_and_run_only_owners() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let mut migrator = sqlx::migrate!("./migrations");
        migrator.migrations = std::borrow::Cow::Owned(
            migrator
                .migrations
                .into_owned()
                .into_iter()
                .filter(|migration| migration.version != 20261211230002)
                .collect(),
        );
        migrator.run(&pool).await.unwrap();
        let owner = inserted_task(&pool, "legacy", None).await;
        TaskRecord::update_worktree_state(
            &pool,
            owner.id,
            Some("/tmp/ch/1234-task".into()),
            false,
            false,
        )
        .await
        .unwrap();
        TaskRecord::update_branch(&pool, owner.id, Some("ch/1234-task".into()))
            .await
            .unwrap();
        let visitor = inserted_task(&pool, "visitor", None).await;
        let mut run = TaskRun::new_local(visitor.id, None);
        run.workspace_path = Some("/tmp/ch/1234-task".into());
        run.container_ref = Some("/tmp/ch/1234-task".into());
        run.insert(&pool).await.unwrap();
        sqlx::raw_sql(include_str!(
            "../../migrations/20261211230002_worktrees.sql"
        ))
        .execute(&pool)
        .await
        .unwrap();
        let record = Worktree::get(&pool, "/tmp/ch/1234-task")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(record.branch.as_deref(), Some("ch/1234-task"));
        assert_eq!(
            TaskRecord::worktree_paths_used_by(&pool, visitor.id)
                .await
                .unwrap(),
            ["/tmp/ch/1234-task"]
        );
        assert!(TaskRecord::exclusive_worktree_paths(&pool, owner.id)
            .await
            .unwrap()
            .is_empty());
    }

    const SHARED_WORKTREE: &str = "/tmp/worktrees/ch/shared";

    /// A task working in `path` whose only run ended `hours_ago` hours ago, or
    /// is still running when `hours_ago` is None.
    async fn task_in_worktree(pool: &Pool<Sqlite>, path: &str, hours_ago: Option<i64>) -> Uuid {
        let task = inserted_task(pool, "shared", None).await;
        TaskRecord::update_worktree_state(pool, task.id, Some(path.to_string()), false, false)
            .await
            .unwrap();
        let mut run = TaskRun::new_local(task.id, None);
        run.container_ref = Some(path.to_string());
        run.workspace_path = Some(path.to_string());
        run.status = RunStatus::Running;
        run.started_at = Some(Utc::now());
        if let Some(hours) = hours_ago {
            let ended = Utc::now() - chrono::Duration::hours(hours);
            run.status = RunStatus::Completed;
            run.started_at = Some(ended);
            run.completed_at = Some(ended);
        }
        run.insert(pool).await.unwrap();
        sqlx::query(
            "UPDATE task_records SET updated_at = datetime('now', '-100 days') WHERE id = ?",
        )
        .bind(task.id)
        .execute(pool)
        .await
        .unwrap();
        task.id
    }

    async fn expired_paths(pool: &Pool<Sqlite>) -> Vec<String> {
        TaskRecord::find_expired_worktrees(pool)
            .await
            .unwrap()
            .into_iter()
            .map(|(path, _repo)| path)
            .collect()
    }

    #[tokio::test]
    async fn a_worktree_idle_for_72_hours_expires() {
        let pool = migrated_pool().await;
        task_in_worktree(&pool, SHARED_WORKTREE, Some(80)).await;

        assert_eq!(
            expired_paths(&pool).await,
            vec![SHARED_WORKTREE.to_string()]
        );
    }

    #[tokio::test]
    async fn a_shared_worktree_stays_while_any_session_on_it_was_recently_active() {
        let pool = migrated_pool().await;
        task_in_worktree(&pool, SHARED_WORKTREE, Some(80)).await;
        task_in_worktree(&pool, SHARED_WORKTREE, Some(1)).await;

        assert!(
            expired_paths(&pool).await.is_empty(),
            "the stale session must not reclaim a worktree another session just used"
        );
    }

    #[tokio::test]
    async fn a_shared_worktree_stays_while_any_session_on_it_is_running() {
        let pool = migrated_pool().await;
        task_in_worktree(&pool, SHARED_WORKTREE, Some(80)).await;
        task_in_worktree(&pool, SHARED_WORKTREE, None).await;

        assert!(expired_paths(&pool).await.is_empty());
    }

    #[tokio::test]
    async fn a_session_that_only_ran_in_a_worktree_still_keeps_it_alive() {
        let pool = migrated_pool().await;
        task_in_worktree(&pool, SHARED_WORKTREE, Some(80)).await;
        // A session whose own record points elsewhere (or nowhere) but whose
        // run executed in the shared worktree.
        let visitor = task_in_worktree(&pool, SHARED_WORKTREE, Some(1)).await;
        TaskRecord::update_worktree_state(&pool, visitor, None, false, false)
            .await
            .unwrap();

        assert!(expired_paths(&pool).await.is_empty());
    }

    #[tokio::test]
    async fn an_expired_shared_worktree_is_reported_once() {
        let pool = migrated_pool().await;
        task_in_worktree(&pool, SHARED_WORKTREE, Some(90)).await;
        task_in_worktree(&pool, SHARED_WORKTREE, Some(80)).await;

        assert_eq!(
            expired_paths(&pool).await,
            vec![SHARED_WORKTREE.to_string()]
        );
    }
    /// Every single-row read carries the delegate edge, not only the list
    /// queries: a published task change re-reads the task by id and ships
    /// the whole row, so a lookup without the join would erase the
    /// provenance from the live session list on the task's first update.
    #[tokio::test]
    async fn single_row_reads_carry_the_delegating_task() {
        use crate::models::task_context_ref::{TaskContextRef, TaskContextRefInput};

        let temp_dir = tempfile::tempdir().unwrap();
        let service = crate::DBService::new_with_path(temp_dir.path().join("delegate.db"))
            .await
            .unwrap();
        let pool = service.pool();
        let project_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO project_records (id, name, git_repo_path) VALUES (?, 'proj', '/tmp/delegate')",
        )
        .bind(project_id)
        .execute(pool)
        .await
        .unwrap();
        let source = TaskRecord::new(project_id, "billing revamp", None);
        source.insert(pool).await.unwrap();
        let child = TaskRecord::new(project_id, "schema migration", None);
        child.insert(pool).await.unwrap();
        TaskContextRef::insert_for_task(
            pool,
            child.id,
            None,
            None,
            &TaskContextRefInput::delegate(source.id, Some("billing revamp".to_string())),
            0,
        )
        .await
        .unwrap();

        let slug = child.slug.clone().unwrap();
        let reads = [
            TaskRecord::get(pool, child.id).await.unwrap(),
            TaskRecord::find_by_id(pool, child.id)
                .await
                .unwrap()
                .unwrap(),
            TaskRecord::find_by_slug(pool, &slug)
                .await
                .unwrap()
                .unwrap(),
        ];
        for read in reads {
            assert_eq!(read.delegated_from_id, Some(source.id));
            assert_eq!(read.delegated_from_title.as_deref(), Some("billing revamp"));
        }

        let listed = TaskRecord::list_all(pool).await.unwrap();
        let source_row = listed.iter().find(|task| task.id == source.id).unwrap();
        assert_eq!(
            source_row.delegated_from_id, None,
            "the delegating task has no delegate edge of its own"
        );
    }
    async fn inserted_run(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
        status: &str,
        completed_at: Option<&str>,
    ) {
        sqlx::query(
            "INSERT INTO task_runs (id, task_id, status, completed_at) VALUES (?, ?, ?, ?)",
        )
        .bind(Uuid::new_v4())
        .bind(task_id)
        .bind(status)
        .bind(completed_at)
        .execute(pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn session_activity_is_none_for_an_unknown_session() {
        let pool = migrated_pool().await;
        assert!(TaskRecord::find_session_activity(&pool, "no-such-session")
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn session_activity_resolves_by_slug_and_by_id() {
        let pool = migrated_pool().await;
        let task = inserted_task(&pool, "dev server", None).await;
        let slug = task.slug.clone().expect("inserted tasks carry a slug");

        assert!(TaskRecord::find_session_activity(&pool, &slug)
            .await
            .unwrap()
            .is_some());
        assert!(
            TaskRecord::find_session_activity(&pool, &task.id.to_string())
                .await
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn session_activity_reports_a_running_or_queued_run() {
        let pool = migrated_pool().await;
        let task = inserted_task(&pool, "dev server", None).await;
        inserted_run(&pool, task.id, "completed", Some("2020-01-01 00:00:00")).await;
        inserted_run(&pool, task.id, "running", None).await;

        let activity = TaskRecord::find_session_activity(&pool, &task.id.to_string())
            .await
            .unwrap()
            .unwrap();
        assert!(activity.running);
        assert!(!activity.closed);

        let queued = inserted_task(&pool, "queued", None).await;
        inserted_run(&pool, queued.id, "pending", None).await;
        let activity = TaskRecord::find_session_activity(&pool, &queued.id.to_string())
            .await
            .unwrap()
            .unwrap();
        assert!(activity.running);
    }

    #[tokio::test]
    async fn session_activity_measures_idle_time_from_the_latest_run_completion() {
        let pool = migrated_pool().await;
        let task = inserted_task(&pool, "dev server", None).await;
        inserted_run(&pool, task.id, "completed", Some("2020-01-01 00:00:00")).await;
        inserted_run(&pool, task.id, "failed", Some("2020-01-02 00:00:00")).await;

        let activity = TaskRecord::find_session_activity(&pool, &task.id.to_string())
            .await
            .unwrap()
            .unwrap();
        assert!(!activity.running);
        assert!(!activity.closed);
        let since_latest = (chrono::Utc::now()
            - chrono::NaiveDate::from_ymd_opt(2020, 1, 2)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap()
                .and_utc())
        .to_std()
        .unwrap();
        let drift = since_latest.abs_diff(activity.idle);
        assert!(
            drift < std::time::Duration::from_secs(60),
            "idle {:?} vs {:?}",
            activity.idle,
            since_latest
        );
    }

    #[tokio::test]
    async fn session_activity_of_a_session_without_runs_counts_from_its_last_update() {
        let pool = migrated_pool().await;
        let task = inserted_task(&pool, "never ran", None).await;
        let activity = TaskRecord::find_session_activity(&pool, &task.id.to_string())
            .await
            .unwrap()
            .unwrap();
        assert!(!activity.running);
        assert!(activity.idle < std::time::Duration::from_secs(60));
    }

    #[tokio::test]
    async fn session_activity_is_closed_once_cancelled_or_its_worktree_is_gone() {
        let pool = migrated_pool().await;
        let cancelled = inserted_task(&pool, "cancelled", None).await;
        TaskRecord::update_status(&pool, cancelled.id, TaskStatus::Cancelled)
            .await
            .unwrap();
        let activity = TaskRecord::find_session_activity(&pool, &cancelled.id.to_string())
            .await
            .unwrap()
            .unwrap();
        assert!(activity.closed);

        let reclaimed = inserted_task(&pool, "reclaimed", None).await;
        TaskRecord::mark_worktree_deleted(&pool, reclaimed.id, false)
            .await
            .unwrap();
        let activity = TaskRecord::find_session_activity(&pool, &reclaimed.id.to_string())
            .await
            .unwrap()
            .unwrap();
        assert!(activity.closed);
    }
    #[tokio::test]
    async fn an_archive_carries_its_reason_until_the_status_changes() {
        let pool = migrated_pool().await;
        let task = inserted_task(&pool, "merged work", None).await;
        TaskRecord::archive(&pool, task.id, ArchiveReason::Merged)
            .await
            .unwrap();
        let archived = TaskRecord::get(&pool, task.id).await.unwrap();
        assert_eq!(archived.status, TaskStatus::Cancelled);
        assert!(archived.archived_at.is_some());
        assert_eq!(archived.archive_reason, Some(ArchiveReason::Merged));

        TaskRecord::update_status(&pool, task.id, TaskStatus::Completed)
            .await
            .unwrap();
        let restored = TaskRecord::get(&pool, task.id).await.unwrap();
        assert_eq!(restored.archived_at, None);
        assert_eq!(restored.archive_reason, None);

        TaskRecord::update_status(&pool, task.id, TaskStatus::Cancelled)
            .await
            .unwrap();
        let archived_by_hand = TaskRecord::get(&pool, task.id).await.unwrap();
        assert_eq!(archived_by_hand.archive_reason, Some(ArchiveReason::Manual));

        TaskRecord::archive(&pool, task.id, ArchiveReason::Merged)
            .await
            .unwrap();
        TaskRecord::update_status(&pool, task.id, TaskStatus::Cancelled)
            .await
            .unwrap();
        let archived_again = TaskRecord::get(&pool, task.id).await.unwrap();
        assert_eq!(archived_again.archive_reason, Some(ArchiveReason::Merged));
    }

    #[tokio::test]
    async fn worktree_paths_used_by_a_session_include_shared_ones() {
        let pool = migrated_pool().await;
        let task = task_in_worktree(&pool, SHARED_WORKTREE, Some(1)).await;
        task_in_worktree(&pool, SHARED_WORKTREE, Some(1)).await;

        assert_eq!(
            TaskRecord::worktree_paths_used_by(&pool, task)
                .await
                .unwrap(),
            vec![SHARED_WORKTREE.to_string()]
        );
    }

    async fn archive(pool: &Pool<Sqlite>, task_id: Uuid) {
        TaskRecord::update_status(pool, task_id, TaskStatus::Cancelled)
            .await
            .unwrap();
    }

    /// Archiving promises the session can be restored as it was, and the
    /// worktree's uncommitted files exist nowhere else.
    #[tokio::test]
    async fn an_archived_sessions_worktree_never_expires() {
        let pool = migrated_pool().await;
        let task = task_in_worktree(&pool, SHARED_WORKTREE, Some(80)).await;
        archive(&pool, task).await;

        assert!(expired_paths(&pool).await.is_empty());
    }

    #[tokio::test]
    async fn a_shared_worktree_stays_while_any_session_on_it_is_archived() {
        let pool = migrated_pool().await;
        task_in_worktree(&pool, SHARED_WORKTREE, Some(90)).await;
        let archived = task_in_worktree(&pool, SHARED_WORKTREE, Some(80)).await;
        archive(&pool, archived).await;

        assert!(expired_paths(&pool).await.is_empty());
    }

    const OWN_WORKTREE: &str = "/tmp/worktrees/ch/own";

    #[tokio::test]
    async fn exclusive_worktrees_are_those_no_other_session_uses() {
        let pool = migrated_pool().await;
        let task = task_in_worktree(&pool, OWN_WORKTREE, Some(1)).await;

        assert_eq!(
            TaskRecord::exclusive_worktree_paths(&pool, task)
                .await
                .unwrap(),
            vec![OWN_WORKTREE.to_string()]
        );
    }

    #[tokio::test]
    async fn a_worktree_another_session_ran_in_is_not_exclusive() {
        let pool = migrated_pool().await;
        let task = task_in_worktree(&pool, SHARED_WORKTREE, Some(1)).await;
        let visitor = task_in_worktree(&pool, SHARED_WORKTREE, Some(1)).await;
        TaskRecord::update_worktree_state(&pool, visitor, None, false, false)
            .await
            .unwrap();

        assert!(TaskRecord::exclusive_worktree_paths(&pool, task)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn a_worktree_recorded_before_any_run_is_exclusive() {
        let pool = migrated_pool().await;
        let task = inserted_task(&pool, "fresh", None).await;
        TaskRecord::update_worktree_state(
            &pool,
            task.id,
            Some(OWN_WORKTREE.to_string()),
            false,
            false,
        )
        .await
        .unwrap();

        assert_eq!(
            TaskRecord::exclusive_worktree_paths(&pool, task.id)
                .await
                .unwrap(),
            vec![OWN_WORKTREE.to_string()]
        );
    }
    async fn archived_at(pool: &Pool<Sqlite>, task_id: Uuid) -> Option<DateTime<Utc>> {
        TaskRecord::get(pool, task_id).await.unwrap().archived_at
    }

    /// Sets when the session was archived, for ordering tests.
    async fn archived_days_ago(pool: &Pool<Sqlite>, task_id: Uuid, days: i64) {
        archive(pool, task_id).await;
        sqlx::query("UPDATE task_records SET archived_at = datetime('now', ?) WHERE id = ?")
            .bind(format!("-{days} days"))
            .bind(task_id)
            .execute(pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn archiving_records_when_and_restoring_forgets_it() {
        let pool = migrated_pool().await;
        let task = inserted_task(&pool, "archived", None).await;
        assert_eq!(archived_at(&pool, task.id).await, None);

        archived_days_ago(&pool, task.id, 3).await;
        let first = archived_at(&pool, task.id)
            .await
            .expect("archived_at is set");

        archive(&pool, task.id).await;
        assert_eq!(
            archived_at(&pool, task.id).await,
            Some(first),
            "archiving an archived session keeps the original time"
        );

        TaskRecord::update_status(&pool, task.id, TaskStatus::Pending)
            .await
            .unwrap();
        assert_eq!(archived_at(&pool, task.id).await, None);
    }

    /// Sessions archived before `archived_at` existed date from their last
    /// update, written in the same format new archives use so the two order
    /// together.
    #[tokio::test]
    async fn archived_at_backfill_dates_old_archives_from_their_last_update() {
        const ARCHIVED_AT_MIGRATION: i64 = 20261123000002;
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let mut before = sqlx::migrate!("./migrations");
        before.migrations = before
            .migrations
            .iter()
            .filter(|migration| migration.version < ARCHIVED_AT_MIGRATION)
            .cloned()
            .collect();
        before.run(&pool).await.unwrap();
        let project = crate::models::ProjectRecord::ensure_with_name_hint(&pool, "/tmp/repo", None)
            .await
            .unwrap()
            .project;
        for (title, status) in [("archived", "cancelled"), ("open", "completed")] {
            sqlx::query(
                "INSERT INTO task_records (id, project_id, title, status, created_at, updated_at)
                 VALUES (?, ?, ?, ?, datetime('now'), '2026-11-19T08:30:00.123Z')",
            )
            .bind(Uuid::new_v4())
            .bind(project.id)
            .bind(title)
            .bind(status)
            .execute(&pool)
            .await
            .unwrap();
        }

        sqlx::migrate!("./migrations").run(&pool).await.unwrap();

        let rows: Vec<(String, Option<String>)> =
            sqlx::query_as("SELECT title, archived_at FROM task_records ORDER BY title")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            rows,
            vec![
                (
                    "archived".to_string(),
                    Some("2026-11-19 08:30:00".to_string())
                ),
                ("open".to_string(), None),
            ]
        );
    }

    #[tokio::test]
    async fn other_status_changes_leave_a_session_unarchived() {
        let pool = migrated_pool().await;
        let task = inserted_task(&pool, "working", None).await;
        for status in [
            TaskStatus::InProgress,
            TaskStatus::Completed,
            TaskStatus::Failed,
        ] {
            TaskRecord::update_status(&pool, task.id, status)
                .await
                .unwrap();
            assert_eq!(archived_at(&pool, task.id).await, None, "{status:?}");
        }
    }

    async fn archived_worktree_paths(pool: &Pool<Sqlite>) -> Vec<String> {
        TaskRecord::archived_worktrees(pool)
            .await
            .unwrap()
            .into_iter()
            .map(|worktree| worktree.path)
            .collect()
    }

    const OLD_WORKTREE: &str = "/tmp/worktrees/ch/old";

    #[tokio::test]
    async fn archived_worktrees_come_oldest_archive_first() {
        let pool = migrated_pool().await;
        let recent = task_in_worktree(&pool, OWN_WORKTREE, Some(1)).await;
        let old = task_in_worktree(&pool, OLD_WORKTREE, Some(1)).await;
        archived_days_ago(&pool, recent, 1).await;
        archived_days_ago(&pool, old, 5).await;

        let worktrees = TaskRecord::archived_worktrees(&pool).await.unwrap();

        assert_eq!(
            worktrees
                .iter()
                .map(|w| w.path.as_str())
                .collect::<Vec<_>>(),
            vec![OLD_WORKTREE, OWN_WORKTREE]
        );
        assert_eq!(worktrees[0].git_repo_path, "/tmp/repo");
        assert!(worktrees[0].archived_at < worktrees[1].archived_at);
    }

    #[tokio::test]
    async fn a_worktree_an_unarchived_session_uses_is_not_archived() {
        let pool = migrated_pool().await;
        let archived = task_in_worktree(&pool, SHARED_WORKTREE, Some(1)).await;
        archived_days_ago(&pool, archived, 5).await;
        let visitor = task_in_worktree(&pool, SHARED_WORKTREE, Some(1)).await;
        TaskRecord::update_worktree_state(&pool, visitor, None, false, false)
            .await
            .unwrap();

        assert!(archived_worktree_paths(&pool).await.is_empty());
    }

    /// A worktree several archived sessions share is as old as its most
    /// recent archive: that session was the last to want it.
    #[tokio::test]
    async fn a_shared_archived_worktree_dates_from_its_latest_archive() {
        let pool = migrated_pool().await;
        let first = task_in_worktree(&pool, SHARED_WORKTREE, Some(1)).await;
        let second = task_in_worktree(&pool, SHARED_WORKTREE, Some(1)).await;
        let other = task_in_worktree(&pool, OWN_WORKTREE, Some(1)).await;
        archived_days_ago(&pool, first, 9).await;
        archived_days_ago(&pool, second, 2).await;
        archived_days_ago(&pool, other, 5).await;

        assert_eq!(
            archived_worktree_paths(&pool).await,
            vec![OWN_WORKTREE.to_string(), SHARED_WORKTREE.to_string()]
        );
    }

    #[tokio::test]
    async fn an_archived_session_with_a_queued_or_running_run_keeps_its_worktree() {
        let pool = migrated_pool().await;
        let running = task_in_worktree(&pool, SHARED_WORKTREE, None).await;
        archived_days_ago(&pool, running, 5).await;
        let queued = task_in_worktree(&pool, OWN_WORKTREE, Some(1)).await;
        archived_days_ago(&pool, queued, 5).await;
        inserted_run(&pool, queued, "pending", None).await;

        assert!(archived_worktree_paths(&pool).await.is_empty());
    }

    #[tokio::test]
    async fn an_already_reclaimed_worktree_is_not_archived_any_more() {
        let pool = migrated_pool().await;
        let task = task_in_worktree(&pool, OWN_WORKTREE, Some(1)).await;
        archived_days_ago(&pool, task, 5).await;
        TaskRecord::mark_worktree_deleted(&pool, task, false)
            .await
            .unwrap();

        assert!(archived_worktree_paths(&pool).await.is_empty());
    }
}
