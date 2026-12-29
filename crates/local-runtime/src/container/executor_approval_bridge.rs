use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use approvals::{ApprovalResolvedData, ApprovalWaiter, Approvals, CreateApprovalRequest};
use db::{models::TaskRecord, DBService};
use events::EventService;
use executors::{ExecutorApprovalError, ExecutorApprovalService, QuestionStatus};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Bridges runtime approval storage with the executor approval interface.
pub struct ExecutorApprovalBridge {
    approvals: Approvals,
    task_run_id: Uuid,
    task_id: Uuid,
    db: DBService,
    events: EventService,
    waiters: Mutex<HashMap<String, ApprovalWaiter>>,
    open_questions: Mutex<HashSet<String>>,
}

impl ExecutorApprovalBridge {
    pub fn new(
        approvals: Approvals,
        task_run_id: Uuid,
        task_id: Uuid,
        db: DBService,
        events: EventService,
    ) -> Arc<Self> {
        Arc::new(Self {
            approvals,
            task_run_id,
            task_id,
            db,
            events,
            waiters: Mutex::new(HashMap::new()),
            open_questions: Mutex::new(HashSet::new()),
        })
    }

    /// Mark (or clear) the owning task as waiting on a user answer. Best-effort:
    /// a DB hiccup here must not break the approval round-trip, so failures are
    /// logged and swallowed. The session-end cleanup in the container clears the
    /// flag unconditionally, so a missed clear here cannot strand the spinner.
    async fn set_awaiting_input(&self, awaiting: bool) {
        let task_id = self.task_id;
        match TaskRecord::set_awaiting_input(self.db.pool(), task_id, awaiting).await {
            Ok(()) => self.events.task_changed(task_id).await,
            Err(error) => tracing::warn!(
                %task_id,
                awaiting,
                %error,
                "failed to update awaiting_input flag"
            ),
        }
    }

    async fn create_internal(
        &self,
        tool_name: &str,
        tool_input: serde_json::Value,
    ) -> Result<String, ExecutorApprovalError> {
        let (request, waiter) = self
            .approvals
            .create_with_waiter(CreateApprovalRequest {
                task_run_id: self.task_run_id,
                tool_name: tool_name.to_string(),
                tool_input,
            })
            .await
            .map_err(ExecutorApprovalError::request_failed)?;

        self.waiters.lock().await.insert(request.id.clone(), waiter);
        Ok(request.id)
    }

    async fn wait_internal(
        &self,
        approval_id: &str,
        cancel: CancellationToken,
    ) -> Result<ApprovalResolvedData, ExecutorApprovalError> {
        let waiter = self
            .waiters
            .lock()
            .await
            .remove(approval_id)
            .ok_or_else(|| {
                ExecutorApprovalError::request_failed(format!(
                    "approval waiter not found: {}",
                    approval_id
                ))
            })?;

        tokio::select! {
            _ = cancel.cancelled() => Err(ExecutorApprovalError::Cancelled),
            resolved = waiter => resolved.map_err(|_| ExecutorApprovalError::request_failed("approval waiter dropped")),
        }
    }
}

#[async_trait::async_trait]
impl ExecutorApprovalService for ExecutorApprovalBridge {
    async fn has_policy(&self) -> Result<bool, ExecutorApprovalError> {
        let pool = self.db.pool();
        let task = TaskRecord::get(pool, self.task_id)
            .await
            .map_err(ExecutorApprovalError::request_failed)?;
        let list = crate::plugins::list(pool, task.project_id)
            .await
            .map_err(ExecutorApprovalError::request_failed)?;
        Ok(list.plugins.into_iter().any(|v| {
            v.enabled
                && v.manifest
                    .is_some_and(|m| m.kind == server_contract::plugins::PluginKind::Policy)
        }))
    }
    async fn check_policy(
        &self,
        tool: &str,
        input: &serde_json::Value,
        cancel: CancellationToken,
    ) -> Result<Option<approvals::ApprovalStatus>, ExecutorApprovalError> {
        use crate::plugins::{actions, decide};
        use db::models::{AutomationRun, ProjectRecord};
        use server_contract::plugins::Decision;
        let pool = self.db.pool();
        let task = TaskRecord::get(pool, self.task_id)
            .await
            .map_err(ExecutorApprovalError::request_failed)?;
        let project = ProjectRecord::get(pool, task.project_id)
            .await
            .map_err(ExecutorApprovalError::request_failed)?;
        let run = AutomationRun::find_by_task_run(pool, self.task_run_id)
            .await
            .map_err(ExecutorApprovalError::request_failed)?;
        let origin = match &run {
            Some(r) => r
                .external
                .as_ref()
                .map(|e| actions::origin(&e.trigger))
                .unwrap_or_else(|| "automation".into()),
            None => "chat".into(),
        };
        let actions = actions::tool_actions(
            tool,
            input,
            &origin,
            task.worktree_path
                .as_deref()
                .unwrap_or(&project.git_repo_path),
        );
        if actions.is_empty() {
            return Ok(None);
        }
        let verdict = decide(pool, task.project_id, &actions)
            .await
            .map_err(ExecutorApprovalError::request_failed)?;
        if let Some(reason) = verdict.denial() {
            return Ok(Some(approvals::ApprovalStatus::Denied {
                reason: Some(reason),
            }));
        }
        let external_write = run.is_some_and(|r| r.external.is_some())
            && actions
                .iter()
                .any(|a| a.kind == server_contract::plugins::ActionKind::ExternalWrite);
        if !external_write && verdict.decision != Some(Decision::RequireApproval) {
            return Ok(None);
        }
        let (request, waiter) = self
            .approvals
            .create_guarded(
                CreateApprovalRequest {
                    task_run_id: self.task_run_id,
                    tool_name: tool.into(),
                    tool_input: input.clone(),
                },
                verdict.rule_matches,
            )
            .await
            .map_err(ExecutorApprovalError::request_failed)?;
        tokio::select! {
            _ = cancel.cancelled() => {
                self.approvals.expire(&request.id).await;
                Err(ExecutorApprovalError::Cancelled)
            }
            resolved = waiter => {
                let result = resolved.map_err(ExecutorApprovalError::request_failed)?;
                if result.status==approvals::ApprovalStatus::Approved {
                    let record=self.approvals.find(&request.id).await.map_err(ExecutorApprovalError::request_failed)?;
                    if !record.is_some_and(|r|r.responded_by==Some(approvals::ApprovalActor::User)){
                        return Ok(Some(approvals::ApprovalStatus::Denied{reason:Some("Human approval required".into())}))
                    }
                }
                Ok(Some(result.status))
            }
        }
    }

    async fn create_tool_approval(&self, tool_name: &str) -> Result<String, ExecutorApprovalError> {
        self.create_internal(tool_name, serde_json::Value::Null)
            .await
    }

    async fn create_question_approval(
        &self,
        tool_name: &str,
        tool_input: serde_json::Value,
    ) -> Result<String, ExecutorApprovalError> {
        let approval_id = self.create_internal(tool_name, tool_input).await?;
        // Codex may continue working and ask again before the first answer.
        let mut open = self.open_questions.lock().await;
        open.insert(approval_id.clone());
        if open.len() == 1 {
            self.set_awaiting_input(true).await;
        }
        Ok(approval_id)
    }

    async fn wait_tool_approval(
        &self,
        approval_id: &str,
        cancel: CancellationToken,
    ) -> Result<approvals::ApprovalStatus, ExecutorApprovalError> {
        let resolved = self.wait_internal(approval_id, cancel).await?;
        Ok(resolved.status)
    }

    async fn wait_question_answer(
        &self,
        approval_id: &str,
        cancel: CancellationToken,
    ) -> Result<QuestionStatus, ExecutorApprovalError> {
        let result = self.wait_internal(approval_id, cancel).await;
        if matches!(result, Err(ExecutorApprovalError::Cancelled)) {
            // A server can withdraw a request before its run ends.
            self.approvals.expire(approval_id).await;
        }
        let mut open = self.open_questions.lock().await;
        if open.remove(approval_id) && open.is_empty() {
            self.set_awaiting_input(false).await;
        }
        let resolved = result?;
        if let Some(answers) = resolved.answers {
            return Ok(QuestionStatus::Answered { answers });
        }
        Ok(match resolved.status {
            approvals::ApprovalStatus::TimedOut => QuestionStatus::TimedOut,
            approvals::ApprovalStatus::Approved => QuestionStatus::Resolved { approved: true },
            // A pending status cannot reach here: the waiter only fires on a
            // resolution. Treating it as a denial keeps the fallback safe.
            approvals::ApprovalStatus::Denied { .. } | approvals::ApprovalStatus::Pending => {
                QuestionStatus::Resolved { approved: false }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approvals::{ApprovalActor, ApprovalResponse, ApprovalStatus};

    /// Insert a project + task + run so the bridge has a real task row to flag.
    /// Returns `(task_id, task_run_id)`.
    async fn seed_task(db: &DBService) -> (Uuid, Uuid) {
        let project_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO project_records (id, name, git_repo_path, created_at, updated_at)
             VALUES (?, 'proj', '/tmp', datetime('now'), datetime('now'))",
        )
        .bind(project_id)
        .execute(db.pool())
        .await
        .unwrap();

        let task_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO task_records (id, project_id, title, created_at, updated_at)
             VALUES (?, ?, 'task', datetime('now'), datetime('now'))",
        )
        .bind(task_id)
        .bind(project_id)
        .execute(db.pool())
        .await
        .unwrap();

        let run_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO task_runs (id, task_id, created_at, updated_at)
             VALUES (?, ?, datetime('now'), datetime('now'))",
        )
        .bind(run_id)
        .bind(task_id)
        .execute(db.pool())
        .await
        .unwrap();

        (task_id, run_id)
    }

    fn build_bridge(
        db: &DBService,
        task_run_id: Uuid,
        task_id: Uuid,
    ) -> (Arc<ExecutorApprovalBridge>, Approvals) {
        let approvals = Approvals::new(db.clone());
        let bridge = ExecutorApprovalBridge::new(
            approvals.clone(),
            task_run_id,
            task_id,
            db.clone(),
            EventService::new(db.clone()),
        );
        (bridge, approvals)
    }

    async fn awaiting_input(db: &DBService, task_id: Uuid) -> bool {
        TaskRecord::get(db.pool(), task_id)
            .await
            .unwrap()
            .awaiting_input
    }

    #[tokio::test]
    async fn destructive_change_waits_with_durable_rule_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let db = DBService::new_with_path(dir.path().join("db"))
            .await
            .unwrap();
        let (task, run) = seed_task(&db).await;
        let project = TaskRecord::get(db.pool(), task).await.unwrap().project_id;
        sqlx::query("UPDATE project_records SET git_repo_path=? WHERE id=?")
            .bind(dir.path().to_str())
            .bind(project)
            .execute(db.pool())
            .await
            .unwrap();
        let path = dir.path().join(".chro/plugins/prod-migration-guard");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("chro-plugin.toml"),
            include_str!("../../../domain-rules/vectors/policy.toml"),
        )
        .unwrap();
        let view = crate::plugins::list(db.pool(), project)
            .await
            .unwrap()
            .plugins
            .into_iter()
            .find(|v| v.plugin == "repo.prod-migration-guard")
            .unwrap();
        let ledger = db::plugins::Ledger::new(db.pool(), project);
        assert!(ledger.trust(&view.plugin, &view.sha256).await.unwrap());
        assert!(ledger
            .enable(&view.plugin, &view.sha256, true)
            .await
            .unwrap());
        let (bridge, approvals) = build_bridge(&db, run, task);
        let mut feed = approvals.subscribe();
        let check = tokio::spawn(async move {
            bridge.check_policy("edit",&serde_json::json!({"changes":[{"path":"migrations/a.sql","diff":"-SELECT\n+DROP TABLE example;"}]}),CancellationToken::new()).await.unwrap()
        });
        let pending = tokio::time::timeout(std::time::Duration::from_secs(5), feed.recv())
            .await
            .unwrap()
            .unwrap();
        let record = approvals.find(&pending.request.id).await.unwrap().unwrap();
        assert_eq!(
            record.request.rule_matches[0].rule_id,
            "destructive-migration"
        );
        approvals
            .respond(
                &record.request.id,
                ApprovalResponse {
                    status: ApprovalStatus::Approved,
                    responded_by: ApprovalActor::User,
                    answers: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(check.await.unwrap(), Some(ApprovalStatus::Approved));
    }

    #[tokio::test]
    async fn plain_tool_approval_does_not_mark_awaiting_input() {
        let tmp = tempfile::tempdir().unwrap();
        let db = DBService::new_with_path(tmp.path().join("tool.db"))
            .await
            .unwrap();
        let (task_id, run_id) = seed_task(&db).await;
        let (bridge, _approvals) = build_bridge(&db, run_id, task_id);

        // Regular tool approvals (Bash, Edit, ...) block the agent too, but the
        // "waiting for you" indicator is reserved for AskUserQuestion, so the
        // flag must stay clear here.
        bridge.create_tool_approval("Bash").await.unwrap();

        assert!(!awaiting_input(&db, task_id).await);
    }

    #[tokio::test]
    async fn overlapping_questions_keep_waiting_until_the_last_is_withdrawn() {
        let tmp = tempfile::tempdir().unwrap();
        let db = DBService::new_with_path(tmp.path().join("overlap.db"))
            .await
            .unwrap();
        let (task_id, run_id) = seed_task(&db).await;
        let (bridge, approvals) = build_bridge(&db, run_id, task_id);
        let first = bridge
            .create_question_approval("AskUserQuestion", serde_json::json!({}))
            .await
            .unwrap();
        let second = bridge
            .create_question_approval("AskUserQuestion", serde_json::json!({}))
            .await
            .unwrap();
        approvals.expire(&first).await;
        assert_eq!(
            bridge
                .wait_question_answer(&first, CancellationToken::new())
                .await
                .unwrap(),
            QuestionStatus::TimedOut
        );
        assert!(awaiting_input(&db, task_id).await);
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(matches!(
            bridge.wait_question_answer(&second, cancelled).await,
            Err(ExecutorApprovalError::Cancelled)
        ));
        assert!(!awaiting_input(&db, task_id).await);
        assert!(approvals.pending().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn question_approval_sets_then_clears_awaiting_input() {
        let tmp = tempfile::tempdir().unwrap();
        let db = DBService::new_with_path(tmp.path().join("question.db"))
            .await
            .unwrap();
        let (task_id, run_id) = seed_task(&db).await;
        let (bridge, approvals) = build_bridge(&db, run_id, task_id);

        let approval_id = bridge
            .create_question_approval("AskUserQuestion", serde_json::json!({ "questions": [] }))
            .await
            .unwrap();
        assert!(
            awaiting_input(&db, task_id).await,
            "a pending question must mark the task as awaiting input"
        );

        // Resolving it (oneshot buffers, so responding before the wait is fine).
        let mut answers = HashMap::new();
        answers.insert("Which?".to_string(), "Option A".to_string());
        approvals
            .respond(
                &approval_id,
                ApprovalResponse {
                    status: ApprovalStatus::Approved,
                    answers: Some(answers),
                    responded_by: ApprovalActor::User,
                },
            )
            .await
            .unwrap();

        let status = bridge
            .wait_question_answer(&approval_id, CancellationToken::new())
            .await
            .unwrap();
        assert!(matches!(status, QuestionStatus::Answered { .. }));
        assert!(
            !awaiting_input(&db, task_id).await,
            "resolving the question must clear awaiting_input"
        );
    }
}
