//! The delegate edge is the current reporting relationship. Handoff edges
//! are history: changing the former must never move or replay the latter.

use db::models::{HandoffInfo, TaskContextRef, TaskContextRefInput, TaskRun};
use uuid::Uuid;

use crate::{tasks::TaskService, LocalRuntime, RuntimeError};

/// Only called on a transition out of a nonterminal phase. The supervisor
/// serializes the transition and ignores repeat attempts.
pub(crate) async fn record_failed_start(
    connection: &mut sqlx::SqliteConnection,
    run: &TaskRun,
) -> Result<(), sqlx::Error> {
    let Some((parent, title)) = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT d.target_task_id, c.title FROM task_context_refs d
         JOIN task_records c ON c.id = d.task_id
         WHERE d.task_id = ? AND d.kind = 'delegate' AND d.target_task_id IS NOT NULL",
    )
    .bind(run.task_id)
    .fetch_optional(&mut *connection)
    .await?
    else {
        return Ok(());
    };
    let info = HandoffInfo {
        run_id: run.id,
        commit: None,
        branch: run.branch_name.clone(),
        delivered: false,
    };
    let mut metadata = serde_json::json!(info);
    metadata["failed_start"] = true.into();
    let mut report = TaskContextRefInput::handoff(run.task_id, info, Some(title));
    report.metadata_json = Some(metadata.to_string());
    TaskContextRef::insert_with(connection, parent, None, None, &report, 0).await?;
    Ok(())
}

impl LocalRuntime {
    /// Recover interrupted failed-start notifications after a restart, when
    /// even the orphan sweep may have committed only part of its work.
    pub(super) async fn wake_failed_starts(&self, run: Option<Uuid>) -> Result<(), RuntimeError> {
        let parents: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT task_id FROM task_context_refs
             WHERE kind = 'handoff' AND json_valid(metadata_json)
               AND json_extract(metadata_json, '$.failed_start') = 1
               AND json_extract(metadata_json, '$.delivered') = 0
               AND (?1 IS NULL OR json_extract(metadata_json, '$.run_id') = ?1)",
        )
        .bind(run.map(|id| id.to_string()))
        .fetch_all(self.db().pool())
        .await?;
        for id in parents {
            if let Some(parent) = db::models::TaskRecord::find_by_id(self.db().pool(), id).await? {
                self.schedule_failed_wake(parent);
            }
        }
        Ok(())
    }

    // A wake can start another turn. Leave the failing sender's locks first.
    fn schedule_failed_wake(&self, parent: db::models::TaskRecord) {
        let runtime = self.clone();
        tokio::spawn(async move {
            if let Err(error) = TaskService::new(&runtime)
                .try_delegation_barrier_wake(&parent)
                .await
            {
                tracing::warn!(%error, "could not wake parent after failed start");
            }
        });
    }
}

impl TaskService<'_> {
    /// Compare and swap the delegator. A false result means the caller must
    /// re-read the relationship. Serialize the ancestor walk with all writers,
    /// including a simultaneous attempt to make the opposite change.
    pub async fn reparent(
        &self,
        child: Uuid,
        expected: Option<Uuid>,
        parent: Uuid,
    ) -> Result<bool, RuntimeError> {
        let mut tx = db::begin_write(self.pool()).await?;
        let (same_project, archived, title): (bool, bool, String) = sqlx::query_as(
            "SELECT c.project_id = p.project_id, p.status = 'cancelled', p.title
             FROM task_records c JOIN task_records p ON p.id = ? WHERE c.id = ?",
        )
        .bind(parent)
        .bind(child)
        .fetch_one(&mut *tx)
        .await?;
        if !same_project || archived {
            return Err(RuntimeError::BadRequest(
                "choose a non-archived parent in the same project",
            ));
        }
        let edges: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
            "SELECT id, target_task_id FROM task_context_refs WHERE task_id = ? AND kind = 'delegate'",
        )
        .bind(child)
        .fetch_all(&mut *tx)
        .await?;
        if edges.len() > 1 || edges.first().and_then(|e| e.1) != expected {
            return Ok(false);
        }
        let cycle: bool = sqlx::query_scalar(
            "WITH RECURSIVE ancestors(id) AS (
               SELECT ? UNION
               SELECT r.target_task_id FROM task_context_refs r JOIN ancestors a ON r.task_id = a.id
               WHERE r.kind = 'delegate' AND r.target_task_id IS NOT NULL
             ) SELECT EXISTS(SELECT 1 FROM ancestors WHERE id = ?)",
        )
        .bind(parent)
        .bind(child)
        .fetch_one(&mut *tx)
        .await?;
        if cycle {
            return Err(RuntimeError::BadRequest("delegation would form a cycle"));
        }
        if expected == Some(parent) {
            return Ok(true);
        }
        let busy: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM task_runs WHERE task_id = ? AND status IN ('running','pending'))
                 OR EXISTS(SELECT 1 FROM session_queue WHERE task_id = ?)",
        )
        .bind(child)
        .bind(child)
        .fetch_one(&mut *tx)
        .await?;
        if busy {
            return Err(RuntimeError::SessionBusy);
        }

        // Anchor the transfer to a run, not the wall clock. Even a delayed
        // finalizer for a previously independent session cannot report an old
        // turn to its new parent.
        let runs: Vec<Uuid> =
            sqlx::query_scalar("SELECT id FROM task_runs WHERE task_id = ? ORDER BY rowid DESC")
                .bind(child)
                .fetch_all(&mut *tx)
                .await?;
        // Do not wait for a run to settle while holding the SQLite writer:
        // its handoff needs that writer too.
        if !self
            .runtime()
            .container
            .supervisor()
            .unsettled(&runs)
            .await
            .is_empty()
        {
            return Err(RuntimeError::SessionBusy);
        }
        let last = runs.first();
        let mut edge = TaskContextRefInput::delegate(parent, Some(title));
        if let Some((id, _)) = edges.first() {
            // Preserve the original digest source across repeated moves.
            // A failed delegation may never have produced the boot ref.
            sqlx::query(
                "UPDATE task_context_refs SET target_task_id = ?, label = ?,
                 metadata_json = json_set(COALESCE(metadata_json, '{}'),
                    '$.after_run', ?, '$.boot_parent',
                    COALESCE(json_extract(metadata_json, '$.boot_parent'), hex(target_task_id))),
                 updated_at = datetime('now', 'subsec') WHERE id = ?",
            )
            .bind(parent)
            .bind(edge.label)
            .bind(last.map(Uuid::to_string))
            .bind(id)
            .execute(&mut *tx)
            .await?;
        } else {
            // Attaching an independent session never injected a boot digest.
            edge.metadata_json = last.map(|id| serde_json::json!({"after_run": id}).to_string());
            edge.mode = Some("link".into());
            TaskContextRef::insert_with(&mut *tx, child, None, None, &edge, 0).await?;
        }
        tx.commit().await?;
        self.runtime().events().task_changed(child).await;
        Ok(true)
    }

    pub(super) async fn delegation_pending(&self, parent: Uuid) -> Result<bool, RuntimeError> {
        let waiting: Vec<(Uuid, bool)> = sqlx::query_as(
            "SELECT r.id, r.status IN ('running', 'pending')
             FROM task_context_refs d JOIN task_runs r ON r.task_id = d.task_id
             WHERE d.target_task_id = ? AND d.kind = 'delegate' AND r.status != 'cancelled'",
        )
        .bind(parent)
        .fetch_all(self.pool())
        .await?;
        if waiting.iter().any(|(_, active)| *active) {
            return Ok(true);
        }
        let runs: Vec<_> = waiting.into_iter().map(|(id, _)| id).collect();
        for run in self.runtime().container.supervisor().unsettled(&runs).await {
            if !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM task_context_refs WHERE kind = 'handoff'
                 AND task_id = ? AND json_valid(metadata_json)
                 AND json_extract(metadata_json, '$.run_id') = ?)",
            )
            .bind(parent)
            .bind(run.to_string())
            .fetch_one(self.pool())
            .await?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Resolve the destination and record the report under the same write
    /// lock as reparent. Repeated finalizers can retry the wake, never insert
    /// another report, even if the original parent has changed.
    pub(super) async fn record_handoff(
        &self,
        run: &TaskRun,
        title: String,
    ) -> Result<Option<Uuid>, RuntimeError> {
        let mut tx = db::begin_write(self.pool()).await?;
        let Some(edge) = sqlx::query_as::<_, TaskContextRef>(
            "SELECT * FROM task_context_refs WHERE task_id = ? AND kind = 'delegate'",
        )
        .bind(run.task_id)
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(None);
        };
        let Some(parent) = edge.target_task_id else {
            return Ok(None);
        };
        #[derive(serde::Deserialize)]
        struct Transfer {
            after_run: Uuid,
        }
        if let Some(boundary) = edge
            .metadata_json
            .as_deref()
            .and_then(|json| serde_json::from_str::<Transfer>(json).ok())
        {
            let historical: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM task_runs r JOIN task_runs b ON b.id = ?
                 WHERE r.id = ? AND r.rowid <= b.rowid)",
            )
            .bind(boundary.after_run)
            .bind(run.id)
            .fetch_one(&mut *tx)
            .await?;
            if historical {
                return Ok(None);
            }
        }
        let settled: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM task_context_refs WHERE kind = 'handoff'
             AND target_task_id = ? AND json_valid(metadata_json)
             AND json_extract(metadata_json, '$.run_id') = ?)",
        )
        .bind(run.task_id)
        .bind(run.id.to_string())
        .fetch_one(&mut *tx)
        .await?;
        if !settled {
            let info = HandoffInfo {
                run_id: run.id,
                commit: run.after_head_commit.clone(),
                branch: run.branch_name.clone(),
                delivered: false,
            };
            TaskContextRef::insert_with(
                &mut *tx,
                parent,
                None,
                None,
                &TaskContextRefInput::handoff(run.task_id, info, Some(title)),
                0,
            )
            .await?;
        }
        tx.commit().await?;
        Ok(Some(parent))
    }
}
