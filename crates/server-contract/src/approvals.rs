use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{RuleMatch, RunId, TaskId};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CreateApprovalRequest {
    pub task_run_id: RunId,
    pub tool_name: String,
    pub tool_input: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ApprovalRequest {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rule_matches: Vec<RuleMatch>,
    pub id: String,
    pub task_run_id: RunId,
    pub tool_name: String,
    pub tool_input: Value,
    pub created_at: DateTime<Utc>,
    pub timeout_at: DateTime<Utc>,
}

/// Lossless approval row embedded in task-run log stream documents. Unlike
/// the creation response, stream rows carry their current terminal/pending
/// status and are therefore the renderer's source of truth.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ApprovalRecord {
    pub id: String,
    pub task_run_id: RunId,
    pub tool_name: String,
    pub tool_input: Value,
    pub created_at: DateTime<Utc>,
    pub timeout_at: DateTime<Utc>,
    pub status: ApprovalStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ApprovalStatus {
    Pending,
    Approved,
    Denied {
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    TimedOut,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ApprovalActor {
    #[default]
    User,
    /// An agent answering from a chro session. The server stamps `session`;
    /// `task` is the older client-asserted form still found in stored logs.
    Agent {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<uuid::Uuid>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<String>,
    },
}

impl ApprovalActor {
    fn is_user(&self) -> bool {
        matches!(self, Self::User)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApprovalResponse {
    pub status: ApprovalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<HashMap<String, String>>,
    // The original desktop omits this field and lets the server attribute the
    // response to the user. Agent-authored responses remain explicit.
    #[serde(default, skip_serializing_if = "ApprovalActor::is_user")]
    pub responded_by: ApprovalActor,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApprovalPendingInfo {
    pub approval_id: String,
    pub task_run_id: RunId,
    pub tool_name: String,
    pub requested_at: DateTime<Utc>,
    pub timeout_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<TaskId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_slug: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApprovalsListResponse {
    pub pending: Vec<ApprovalPendingInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ApprovalDetailResponse {
    pub request: Option<ApprovalRequest>,
    pub status: ApprovalStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApprovalStatusResponse {
    pub status: ApprovalStatus,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_response_matches_original_desktop_wire_shape() {
        let response = ApprovalResponse {
            status: ApprovalStatus::Approved,
            answers: Some(HashMap::from([("Which editor?".into(), "Zed".into())])),
            responded_by: ApprovalActor::User,
        };

        assert_eq!(
            serde_json::to_value(response).unwrap(),
            serde_json::json!({
                "status": { "status": "approved" },
                "answers": { "Which editor?": "Zed" }
            })
        );
    }

    #[test]
    fn omitted_actor_deserializes_as_user_but_agent_actor_is_preserved() {
        let user: ApprovalResponse = serde_json::from_value(serde_json::json!({
            "status": { "status": "denied", "reason": "Questions skipped" }
        }))
        .unwrap();
        assert_eq!(user.responded_by, ApprovalActor::User);

        let agent = ApprovalResponse {
            status: ApprovalStatus::Denied { reason: None },
            answers: None,
            responded_by: ApprovalActor::Agent {
                session: Some(uuid::Uuid::nil()),
                task: None,
            },
        };
        assert_eq!(
            serde_json::to_value(agent).unwrap()["responded_by"],
            serde_json::json!({ "kind": "agent", "session": uuid::Uuid::nil() })
        );
    }

    #[test]
    fn stored_agent_answers_keep_their_older_task_form() {
        let actor: ApprovalActor =
            serde_json::from_value(serde_json::json!({ "kind": "agent", "task": "parent-task" }))
                .unwrap();
        assert_eq!(
            actor,
            ApprovalActor::Agent {
                session: None,
                task: Some("parent-task".into()),
            }
        );
        assert_eq!(
            serde_json::to_value(actor).unwrap(),
            serde_json::json!({ "kind": "agent", "task": "parent-task" })
        );
    }

    #[test]
    fn denied_without_reason_matches_original_mcp_wire_shape() {
        let response = ApprovalResponse {
            status: ApprovalStatus::Denied { reason: None },
            answers: Some(HashMap::from([("decision".into(), "deny".into())])),
            responded_by: ApprovalActor::User,
        };
        assert_eq!(
            serde_json::to_value(response).unwrap(),
            serde_json::json!({
                "status": { "status": "denied" },
                "answers": { "decision": "deny" }
            })
        );
    }
}

#[test]
fn legacy_approval_has_no_matches() {
    let row:ApprovalRequest=serde_json::from_value(serde_json::json!({"id":"old","task_run_id":uuid::Uuid::nil(),"tool_name":"Edit","tool_input":{},"created_at":"2026-01-01T00:00:00Z","timeout_at":"2026-01-01T01:00:00Z"})).unwrap();
    assert!(row.rule_matches.is_empty());
}
