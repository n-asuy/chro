//! What came of each turn a session ran in Cloud. The turn's starting and
//! ending working states are git commits (see the cloud workstate module);
//! this record says which one this computer's checkout holds now.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, Pool, Sqlite};
use ts_rs::TS;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, TS)]
#[ts(export, export_to = "cloud-turn-outcome.ts")]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
pub enum CloudTurnOutcome {
    /// The turn is running, or its result has not come back yet.
    Running,
    /// The checkout was as the turn left it, and now holds the result.
    Applied,
    /// The checkout changed while the turn ran; the result waits for a choice.
    Diverged,
    /// The result was merged into the checkout's changes.
    Merged,
    /// The result replaced the checkout's changes, which were set aside.
    Replaced,
    /// The checkout's changes were kept; the result stays only in its ref.
    Kept,
    /// No result came back.
    Failed,
}

impl CloudTurnOutcome {
    /// A choice made about a diverged result.
    pub fn is_resolution(self) -> bool {
        matches!(self, Self::Merged | Self::Replaced | Self::Kept)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, TS)]
#[ts(export, export_to = "cloud-turn.ts")]
pub struct CloudTurn {
    pub task_run_id: Uuid,
    pub task_id: Uuid,
    /// JSON array of the checkout's repository states the turn started from:
    /// `[{path, commit}]`, the top first (see the cloud checkout module).
    pub snapshot: String,
    /// The same for the states the turn ended in, once fetched.
    pub result: Option<String>,
    pub outcome: CloudTurnOutcome,
    /// JSON array of paths a merge left with conflict markers.
    pub conflicts: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl CloudTurn {
    pub async fn start(
        pool: &Pool<Sqlite>,
        task_run_id: Uuid,
        task_id: Uuid,
        snapshot: &str,
    ) -> Result<Self, sqlx::Error> {
        sqlx::query_as::<_, Self>(
            "INSERT INTO cloud_turns (task_run_id, task_id, snapshot) VALUES (?, ?, ?)
             ON CONFLICT(task_run_id) DO UPDATE SET snapshot = excluded.snapshot,
                 result = NULL, outcome = 'running', conflicts = NULL,
                 updated_at = datetime('now', 'subsec')
             RETURNING *",
        )
        .bind(task_run_id)
        .bind(task_id)
        .bind(snapshot)
        .fetch_one(pool)
        .await
    }

    pub async fn find(pool: &Pool<Sqlite>, task_run_id: Uuid) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>("SELECT * FROM cloud_turns WHERE task_run_id = ?")
            .bind(task_run_id)
            .fetch_optional(pool)
            .await
    }

    /// The session's latest turn, if its result waits for a choice.
    pub async fn waiting(pool: &Pool<Sqlite>, task_id: Uuid) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(
            "SELECT * FROM cloud_turns WHERE task_id = ?
             ORDER BY created_at DESC LIMIT 1",
        )
        .bind(task_id)
        .fetch_optional(pool)
        .await
        .map(|turn| turn.filter(|t| t.outcome == CloudTurnOutcome::Diverged))
    }

    /// Records the result and what became of it.
    pub async fn finish(
        pool: &Pool<Sqlite>,
        task_run_id: Uuid,
        result: Option<&str>,
        outcome: CloudTurnOutcome,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE cloud_turns SET result = COALESCE(?, result), outcome = ?,
                 updated_at = datetime('now', 'subsec')
             WHERE task_run_id = ?",
        )
        .bind(result)
        .bind(outcome)
        .bind(task_run_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Records the choice made about a diverged result. Only a diverged
    /// result can be resolved, and only once.
    pub async fn resolve(
        pool: &Pool<Sqlite>,
        task_run_id: Uuid,
        outcome: CloudTurnOutcome,
        conflicts: &[String],
    ) -> Result<bool, sqlx::Error> {
        debug_assert!(outcome.is_resolution());
        let conflicts =
            (!conflicts.is_empty()).then(|| serde_json::to_string(conflicts).unwrap_or_default());
        let done = sqlx::query(
            "UPDATE cloud_turns SET outcome = ?, conflicts = ?,
                 updated_at = datetime('now', 'subsec')
             WHERE task_run_id = ? AND outcome = 'diverged'",
        )
        .bind(outcome)
        .bind(conflicts)
        .bind(task_run_id)
        .execute(pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }
}
