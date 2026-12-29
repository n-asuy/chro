use std::{collections::HashMap, sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use db::{
    models::{ApprovalResolution, ApprovalRow},
    DBService,
};
use thiserror::Error;
use tokio::sync::{broadcast, oneshot, Mutex};
use uuid::Uuid;

use crate::types::{
    ApprovalActor, ApprovalPendingInfo, ApprovalRecord, ApprovalRequest, ApprovalResponse,
    ApprovalStatus, CreateApprovalRequest,
};

#[derive(Debug, Error)]
pub enum ApprovalError {
    #[error("approval not found")]
    NotFound,
    #[error("approval already completed")]
    AlreadyCompleted,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("stored approval is malformed: {0}")]
    Malformed(#[from] serde_json::Error),
}

/// Data sent when an approval is resolved.
#[derive(Clone)]
pub struct ApprovalResolvedData {
    pub status: ApprovalStatus,
    pub answers: Option<std::collections::HashMap<String, String>>,
}

pub type ApprovalWaiter = oneshot::Receiver<ApprovalResolvedData>;

const TOPIC_CAPACITY: usize = 256;

/// Approvals agents ask for, stored in the database, and the waiters of the
/// agents blocked on them in this process.
///
/// Every change (a new request, an answer, a timeout) is published on the
/// service's own topic ([`Approvals::subscribe`]). An approval nobody answers
/// is resolved by [`ApprovalActor::System`]: at its deadline, or when its run
/// ends first ([`Approvals::close_run`]).
#[derive(Clone)]
pub struct Approvals {
    db: DBService,
    waiters: Arc<Mutex<HashMap<String, Vec<oneshot::Sender<ApprovalResolvedData>>>>>,
    changes: broadcast::Sender<ApprovalRecord>,
}

impl Approvals {
    pub fn new(db: DBService) -> Self {
        Self {
            db,
            waiters: Arc::new(Mutex::new(HashMap::new())),
            changes: broadcast::channel(TOPIC_CAPACITY).0,
        }
    }

    /// Every approval change from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<ApprovalRecord> {
        self.changes.subscribe()
    }

    pub async fn create_with_waiter(
        &self,
        payload: CreateApprovalRequest,
    ) -> Result<(ApprovalRequest, ApprovalWaiter), ApprovalError> {
        self.register(ApprovalRequest::new(payload), true)
            .await
            .map(|(request, waiter)| (request, waiter.expect("a waiter was asked for")))
    }

    pub async fn create_guarded(
        &self,
        payload: CreateApprovalRequest,
        matches: Vec<crate::RuleMatch>,
    ) -> Result<(ApprovalRequest, ApprovalWaiter), ApprovalError> {
        let mut request = ApprovalRequest::new(payload);
        request.rule_matches = matches;
        self.forward_with_waiter(request).await
    }
    /// Mirror an authenticated remote request without changing its identity or
    /// deadline. Executor log entries refer to this ID, so generating a new ID
    /// would disconnect the desktop approval card from its response controls.
    pub async fn forward_with_waiter(
        &self,
        request: ApprovalRequest,
    ) -> Result<(ApprovalRequest, ApprovalWaiter), ApprovalError> {
        self.register(request, true)
            .await
            .map(|(request, waiter)| (request, waiter.expect("a waiter was asked for")))
    }

    pub async fn create(
        &self,
        payload: CreateApprovalRequest,
    ) -> Result<ApprovalRequest, ApprovalError> {
        self.register(ApprovalRequest::new(payload), false)
            .await
            .map(|(request, _)| request)
    }

    async fn register(
        &self,
        request: ApprovalRequest,
        wait: bool,
    ) -> Result<(ApprovalRequest, Option<ApprovalWaiter>), ApprovalError> {
        let row = ApprovalRow {
            id: request.id.clone(),
            task_run_id: request.task_run_id,
            tool_name: request.tool_name.clone(),
            tool_input: serde_json::to_string(&request.tool_input)?,
            rule_matches: serde_json::to_string(&request.rule_matches)?,
            status: "pending".to_string(),
            denial_reason: None,
            answers: None,
            responded_by: None,
            created_at: request.created_at,
            timeout_at: request.timeout_at,
            resolved_at: None,
        };
        // The waiter is in place before the row exists, so an answer that
        // arrives the moment it is stored still reaches the agent.
        let waiter = if wait {
            let (tx, rx) = oneshot::channel();
            self.waiters
                .lock()
                .await
                .entry(request.id.clone())
                .or_default()
                .push(tx);
            Some(rx)
        } else {
            None
        };
        if !row.insert(self.db.pool()).await? {
            // The id is taken: this caller's waiter is dropped with its
            // receiver, and the existing approval's waiters stay.
            return Err(ApprovalError::AlreadyCompleted);
        }
        self.publish(ApprovalRecord {
            request: request.clone(),
            status: ApprovalStatus::Pending,
            answers: None,
            responded_by: None,
        });
        self.spawn_timeout(request.id.clone(), request.timeout_at);
        Ok((request, waiter))
    }

    pub async fn respond(
        &self,
        id: &str,
        response: ApprovalResponse,
    ) -> Result<ApprovalStatus, ApprovalError> {
        if response.status == ApprovalStatus::Pending {
            return Err(ApprovalError::AlreadyCompleted);
        }
        self.resolve(id, response).await
    }

    async fn resolve(
        &self,
        id: &str,
        response: ApprovalResponse,
    ) -> Result<ApprovalStatus, ApprovalError> {
        let (status, denial_reason) = match &response.status {
            ApprovalStatus::Denied { reason } => ("denied", reason.clone()),
            other => (other.as_str(), None),
        };
        let resolution = ApprovalResolution {
            status: status.to_string(),
            denial_reason,
            answers: response
                .answers
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
            responded_by: serde_json::to_string(&response.responded_by)?,
            resolved_at: Utc::now(),
        };
        if !ApprovalRow::resolve(self.db.pool(), id, &resolution).await? {
            return match ApprovalRow::find(self.db.pool(), id).await? {
                Some(_) => Err(ApprovalError::AlreadyCompleted),
                None => Err(ApprovalError::NotFound),
            };
        }
        let data = ApprovalResolvedData {
            status: response.status.clone(),
            answers: response.answers.clone(),
        };
        for waiter in self.waiters.lock().await.remove(id).unwrap_or_default() {
            let _ = waiter.send(data.clone());
        }
        if let Some(record) = self.find(id).await? {
            self.publish(record);
        }
        Ok(response.status)
    }

    /// Resolve every approval of `run_id` still pending: its run ended, so
    /// nothing can act on an answer any more.
    pub async fn close_run(&self, run_id: Uuid) -> Result<(), ApprovalError> {
        for row in ApprovalRow::list_by_run(self.db.pool(), run_id).await? {
            if row.status == "pending" {
                self.expire(&row.id).await;
            }
        }
        Ok(())
    }

    /// Resolve every pending approval whose run is over, as at startup when
    /// no agent of an earlier process is left to answer.
    pub async fn close_ended_runs(&self) -> Result<(), ApprovalError> {
        for row in ApprovalRow::pending_of_ended_runs(self.db.pool()).await? {
            self.expire(&row.id).await;
        }
        Ok(())
    }

    /// Close an unanswered request, including one withdrawn by the executor.
    pub async fn expire(&self, id: &str) {
        let expired = ApprovalResponse {
            status: ApprovalStatus::TimedOut,
            answers: None,
            responded_by: ApprovalActor::System,
        };
        match self.resolve(id, expired).await {
            Ok(_) | Err(ApprovalError::AlreadyCompleted) | Err(ApprovalError::NotFound) => {}
            Err(error) => tracing::warn!(approval_id = %id, %error, "approval was not expired"),
        }
    }

    /// The approval's current status, or `None` when it does not exist. A
    /// pending approval past its deadline reads as timed out.
    pub async fn status(&self, id: &str) -> Result<Option<ApprovalStatus>, ApprovalError> {
        Ok(self.find(id).await?.map(|record| {
            if record.status == ApprovalStatus::Pending && Utc::now() >= record.request.timeout_at {
                ApprovalStatus::TimedOut
            } else {
                record.status
            }
        }))
    }

    /// The approval, whatever its status.
    pub async fn find(&self, id: &str) -> Result<Option<ApprovalRecord>, ApprovalError> {
        ApprovalRow::find(self.db.pool(), id)
            .await?
            .map(record_of)
            .transpose()
    }

    /// Return the full pending request for a run, if any. Unlike
    /// [`Self::pending`], this includes `tool_input`, so callers can surface
    /// what the agent is blocked on (e.g. the AskUserQuestion question text).
    pub async fn pending_request_for_run(
        &self,
        task_run_id: Uuid,
    ) -> Result<Option<ApprovalRequest>, ApprovalError> {
        Ok(self
            .list_for_run(task_run_id)
            .await?
            .into_iter()
            .find(|record| record.status == ApprovalStatus::Pending)
            .map(|record| record.request))
    }

    pub async fn pending(&self) -> Result<Vec<ApprovalPendingInfo>, ApprovalError> {
        ApprovalRow::pending(self.db.pool())
            .await?
            .into_iter()
            .map(|row| record_of(row).map(|record| record.pending_info()))
            .collect()
    }

    /// Return the full request for an approval id, if it is still pending.
    /// Used to surface `tool_input` (e.g. the AskUserQuestion prompt) and to
    /// resolve the owning run for the self-approval ban.
    pub async fn request(&self, id: &str) -> Result<Option<ApprovalRequest>, ApprovalError> {
        Ok(self
            .find(id)
            .await?
            .filter(|record| record.status == ApprovalStatus::Pending)
            .map(|record| record.request))
    }

    /// A run's approvals, in the order they were asked.
    pub async fn list_for_run(&self, run_id: Uuid) -> Result<Vec<ApprovalRecord>, ApprovalError> {
        ApprovalRow::list_by_run(self.db.pool(), run_id)
            .await?
            .into_iter()
            .map(record_of)
            .collect()
    }

    fn publish(&self, record: ApprovalRecord) {
        let _ = self.changes.send(record);
    }

    fn spawn_timeout(&self, id: String, timeout_at: DateTime<Utc>) {
        let approvals = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(timeout_duration(timeout_at)).await;
            approvals.expire(&id).await;
        });
    }
}

fn record_of(row: ApprovalRow) -> Result<ApprovalRecord, ApprovalError> {
    let status = match row.status.as_str() {
        "pending" => ApprovalStatus::Pending,
        "approved" => ApprovalStatus::Approved,
        "denied" => ApprovalStatus::Denied {
            reason: row.denial_reason,
        },
        _ => ApprovalStatus::TimedOut,
    };
    Ok(ApprovalRecord {
        request: ApprovalRequest {
            id: row.id,
            task_run_id: row.task_run_id,
            tool_name: row.tool_name,
            tool_input: serde_json::from_str(&row.tool_input)?,
            rule_matches: serde_json::from_str(&row.rule_matches)?,
            created_at: row.created_at,
            timeout_at: row.timeout_at,
        },
        status,
        answers: row
            .answers
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?,
        responded_by: row
            .responded_by
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?,
    })
}

fn timeout_duration(timeout_at: DateTime<Utc>) -> Duration {
    (timeout_at - Utc::now()).to_std().unwrap_or(Duration::ZERO)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A database with one run to attach approvals to.
    async fn approvals_with_run() -> (Approvals, Uuid, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let db = DBService::new_with_path(dir.path().join("approvals.db"))
            .await
            .unwrap();
        let project_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO project_records (id, name, git_repo_path) VALUES (?, 'p', '/tmp/p')",
        )
        .bind(project_id)
        .execute(db.pool())
        .await
        .unwrap();
        let task_id = Uuid::new_v4();
        sqlx::query("INSERT INTO task_records (id, project_id, title) VALUES (?, ?, 't')")
            .bind(task_id)
            .bind(project_id)
            .execute(db.pool())
            .await
            .unwrap();
        let run_id = Uuid::new_v4();
        sqlx::query("INSERT INTO task_runs (id, task_id, status) VALUES (?, ?, 'running')")
            .bind(run_id)
            .bind(task_id)
            .execute(db.pool())
            .await
            .unwrap();
        (Approvals::new(db), run_id, dir)
    }

    fn bash(run_id: Uuid) -> CreateApprovalRequest {
        CreateApprovalRequest {
            task_run_id: run_id,
            tool_name: "Bash".to_string(),
            tool_input: serde_json::json!({ "command": "ls" }),
        }
    }

    #[test]
    fn responded_by_defaults_to_user_when_omitted() {
        // The UI never sends `responded_by`; it must deserialize as User so
        // attribution is recorded, never null.
        let response: ApprovalResponse =
            serde_json::from_value(serde_json::json!({ "status": { "status": "approved" } }))
                .unwrap();
        assert!(matches!(response.responded_by, ApprovalActor::User));
    }

    /// The approval is stored, so another reader (another request, a later
    /// process) sees it and who answered it.
    #[tokio::test]
    async fn an_answered_approval_is_stored_with_who_answered() {
        let (approvals, run_id, _dir) = approvals_with_run().await;
        let parent_session = Uuid::new_v4();
        let request = approvals.create(bash(run_id)).await.unwrap();

        approvals
            .respond(
                &request.id,
                ApprovalResponse {
                    status: ApprovalStatus::Approved,
                    answers: None,
                    responded_by: ApprovalActor::Agent {
                        session: parent_session,
                    },
                },
            )
            .await
            .unwrap();

        let reread = Approvals::new(approvals.db.clone());
        let record = reread.find(&request.id).await.unwrap().unwrap();
        assert_eq!(record.status, ApprovalStatus::Approved);
        assert_eq!(
            record.responded_by,
            Some(ApprovalActor::Agent {
                session: parent_session
            })
        );
        let patch = record.patch();
        let log_types::LogEntry::JsonPatch(patch) = patch else {
            panic!("a patch");
        };
        assert_eq!(patch[0]["value"]["responded_by"]["kind"], "agent");
        assert!(reread.pending().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn every_change_is_published_on_the_approvals_topic() {
        let (approvals, run_id, _dir) = approvals_with_run().await;
        let mut changes = approvals.subscribe();
        let (request, _waiter) = approvals.create_with_waiter(bash(run_id)).await.unwrap();
        approvals
            .respond(
                &request.id,
                ApprovalResponse {
                    status: ApprovalStatus::Denied {
                        reason: Some("no".into()),
                    },
                    answers: None,
                    responded_by: ApprovalActor::User,
                },
            )
            .await
            .unwrap();

        assert_eq!(
            changes.recv().await.unwrap().status,
            ApprovalStatus::Pending
        );
        let resolved = changes.recv().await.unwrap();
        assert_eq!(
            resolved.status,
            ApprovalStatus::Denied {
                reason: Some("no".into())
            }
        );
        assert_eq!(resolved.responded_by, Some(ApprovalActor::User));
    }

    /// An approval nobody answered is resolved by the system, never recorded
    /// as a person's answer.
    #[tokio::test]
    async fn an_approval_left_when_its_run_ends_times_out_by_the_system() {
        let (approvals, run_id, _dir) = approvals_with_run().await;
        let (request, waiter) = approvals.create_with_waiter(bash(run_id)).await.unwrap();

        approvals.close_run(run_id).await.unwrap();

        assert_eq!(waiter.await.unwrap().status, ApprovalStatus::TimedOut);
        let record = approvals.find(&request.id).await.unwrap().unwrap();
        assert_eq!(record.status, ApprovalStatus::TimedOut);
        assert_eq!(record.responded_by, Some(ApprovalActor::System));
    }

    #[tokio::test]
    async fn an_approval_past_its_deadline_times_out_by_the_system() {
        let (approvals, run_id, _dir) = approvals_with_run().await;
        let mut request = ApprovalRequest::new(bash(run_id));
        request.timeout_at = Utc::now();
        let (request, waiter) = approvals.forward_with_waiter(request).await.unwrap();

        assert_eq!(waiter.await.unwrap().status, ApprovalStatus::TimedOut);
        let record = approvals.find(&request.id).await.unwrap().unwrap();
        assert_eq!(record.responded_by, Some(ApprovalActor::System));
    }

    #[tokio::test]
    async fn approvals_of_runs_that_ended_are_closed_at_startup() {
        let (approvals, run_id, _dir) = approvals_with_run().await;
        let request = approvals.create(bash(run_id)).await.unwrap();
        sqlx::query("UPDATE task_runs SET status = 'failed' WHERE id = ?")
            .bind(run_id)
            .execute(approvals.db.pool())
            .await
            .unwrap();

        approvals.close_ended_runs().await.unwrap();

        assert_eq!(
            approvals.status(&request.id).await.unwrap(),
            Some(ApprovalStatus::TimedOut)
        );
    }

    #[tokio::test]
    async fn forwarded_request_keeps_the_log_id_deadline_and_answer_waiter() {
        let (approvals, run_id, _dir) = approvals_with_run().await;
        let mut original = ApprovalRequest::new(bash(run_id));
        original.timeout_at = Utc::now() + chrono::Duration::minutes(5);
        let (forwarded, waiter) = approvals
            .forward_with_waiter(original.clone())
            .await
            .unwrap();
        assert_eq!(forwarded.id, original.id);
        assert_eq!(forwarded.timeout_at, original.timeout_at);
        assert!(approvals
            .forward_with_waiter(original.clone())
            .await
            .is_err());
        approvals
            .respond(
                &original.id,
                ApprovalResponse {
                    status: ApprovalStatus::Approved,
                    answers: None,
                    responded_by: ApprovalActor::User,
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            waiter.await.unwrap().status,
            ApprovalStatus::Approved
        ));
        assert!(approvals.forward_with_waiter(original).await.is_err());
        assert!(matches!(
            approvals
                .respond(
                    &forwarded.id,
                    ApprovalResponse {
                        status: ApprovalStatus::Approved,
                        answers: None,
                        responded_by: ApprovalActor::User,
                    },
                )
                .await,
            Err(ApprovalError::AlreadyCompleted)
        ));
    }
}
