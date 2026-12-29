//! Approvals an agent asked for and how they were answered.
//!
//! The row is the approval's record of truth; the approvals service keeps
//! only the in-process waiters of a running agent beside it. JSON columns
//! (`tool_input`, `answers`, `responded_by`) hold the service's own types.

use chrono::{DateTime, Utc};
use sqlx::{FromRow, Pool, Sqlite};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct ApprovalRow {
    pub id: String,
    pub task_run_id: Uuid,
    pub tool_name: String,
    pub tool_input: String,
    pub rule_matches: String,
    /// `pending`, `approved`, `denied` or `timed_out`.
    pub status: String,
    pub denial_reason: Option<String>,
    pub answers: Option<String>,
    pub responded_by: Option<String>,
    pub created_at: DateTime<Utc>,
    pub timeout_at: DateTime<Utc>,
    pub resolved_at: Option<DateTime<Utc>>,
}

/// How an approval was resolved.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalResolution {
    /// `approved`, `denied` or `timed_out`.
    pub status: String,
    pub denial_reason: Option<String>,
    pub answers: Option<String>,
    pub responded_by: String,
    pub resolved_at: DateTime<Utc>,
}

impl ApprovalRow {
    /// Store a new pending approval. `false` when an approval with this id
    /// already exists.
    pub async fn insert(&self, pool: &Pool<Sqlite>) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "INSERT OR IGNORE INTO approvals
                (id, task_run_id, tool_name, tool_input, rule_matches, status, created_at, timeout_at)
             VALUES (?, ?, ?, ?, ?, 'pending', ?, ?)",
        )
        .bind(&self.id)
        .bind(self.task_run_id)
        .bind(&self.tool_name)
        .bind(&self.tool_input).bind(&self.rule_matches)
        .bind(self.created_at)
        .bind(self.timeout_at)
        .execute(pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Resolve the approval if it is still pending. `false` when it was not
    /// (already resolved, or unknown).
    pub async fn resolve(
        pool: &Pool<Sqlite>,
        id: &str,
        resolution: &ApprovalResolution,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE approvals
             SET status = ?, denial_reason = ?, answers = ?, responded_by = ?, resolved_at = ?
             WHERE id = ? AND status = 'pending'",
        )
        .bind(&resolution.status)
        .bind(&resolution.denial_reason)
        .bind(&resolution.answers)
        .bind(&resolution.responded_by)
        .bind(resolution.resolved_at)
        .bind(id)
        .execute(pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn find(pool: &Pool<Sqlite>, id: &str) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>("SELECT * FROM approvals WHERE id = ?")
            .bind(id)
            .fetch_optional(pool)
            .await
    }

    /// Every pending approval, oldest first.
    pub async fn pending(pool: &Pool<Sqlite>) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(
            "SELECT * FROM approvals WHERE status = 'pending' ORDER BY created_at, rowid",
        )
        .fetch_all(pool)
        .await
    }

    /// A run's approvals in the order they were asked.
    pub async fn list_by_run(pool: &Pool<Sqlite>, run_id: Uuid) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(
            "SELECT * FROM approvals WHERE task_run_id = ? ORDER BY created_at, rowid",
        )
        .bind(run_id)
        .fetch_all(pool)
        .await
    }

    /// Pending approvals of runs that are no longer pending or running.
    pub async fn pending_of_ended_runs(pool: &Pool<Sqlite>) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(
            "SELECT a.* FROM approvals a JOIN task_runs r ON r.id = a.task_run_id
             WHERE a.status = 'pending' AND r.status NOT IN ('pending', 'running')
             ORDER BY a.created_at, a.rowid",
        )
        .fetch_all(pool)
        .await
    }
}
