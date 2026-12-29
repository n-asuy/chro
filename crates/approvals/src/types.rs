use chrono::{DateTime, Duration, Utc};
use db::plugins::RuleMatch;
use log_types::LogEntry;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const APPROVAL_TIMEOUT_SECONDS: i64 = 3600; // 1 hour timeout

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateApprovalRequest {
    pub task_run_id: Uuid,
    pub tool_name: String,
    pub tool_input: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rule_matches: Vec<RuleMatch>,
    pub id: String,
    pub task_run_id: Uuid,
    pub tool_name: String,
    pub tool_input: serde_json::Value,
    pub created_at: DateTime<Utc>,
    pub timeout_at: DateTime<Utc>,
}

impl ApprovalRequest {
    pub fn new(payload: CreateApprovalRequest) -> Self {
        let now = Utc::now();
        Self {
            rule_matches: Vec::new(),
            id: Uuid::new_v4().to_string(),
            task_run_id: payload.task_run_id,
            tool_name: payload.tool_name,
            tool_input: payload.tool_input,
            created_at: now,
            timeout_at: now + Duration::seconds(APPROVAL_TIMEOUT_SECONDS),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ApprovalStatus {
    Pending,
    Approved,
    Denied { reason: Option<String> },
    TimedOut,
}

impl ApprovalStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            ApprovalStatus::Pending => "pending",
            ApprovalStatus::Approved => "approved",
            ApprovalStatus::Denied { .. } => "denied",
            ApprovalStatus::TimedOut => "timed_out",
        }
    }
}

/// Who answered an approval. Always concrete: an omitted `responded_by`
/// reads as [`ApprovalActor::User`]. Only the server sets
/// [`ApprovalActor::Agent`], from the session token an agent's call carried,
/// and [`ApprovalActor::System`], when no one answered (the request timed
/// out, or its run ended first); a client cannot claim either.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ApprovalActor {
    #[default]
    User,
    /// An agent answering from a chro session.
    Agent { session: Uuid },
    /// chro itself, resolving an approval nobody answered.
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalResponse {
    pub status: ApprovalStatus,
    /// Optional answers for AskUserQuestion tool.
    /// Keys are question texts, values are selected option labels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<std::collections::HashMap<String, String>>,
    /// Who is answering. Defaults to [`ApprovalActor::User`] when omitted so
    /// attribution is always recorded, never null.
    #[serde(default)]
    pub responded_by: ApprovalActor,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalPendingInfo {
    pub approval_id: String,
    pub task_run_id: Uuid,
    pub tool_name: String,
    pub requested_at: DateTime<Utc>,
    pub timeout_at: DateTime<Utc>,
    /// Owning task of `task_run_id`. Enriched at the route layer, so it is
    /// `None` in service-built values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_slug: Option<String>,
}

/// An approval as it stands: the request, its status, and who resolved it.
/// This is what the approvals topic carries on every change.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalRecord {
    pub request: ApprovalRequest,
    pub status: ApprovalStatus,
    pub answers: Option<std::collections::HashMap<String, String>>,
    pub responded_by: Option<ApprovalActor>,
}

impl ApprovalRecord {
    pub fn pending_info(&self) -> ApprovalPendingInfo {
        ApprovalPendingInfo {
            approval_id: self.request.id.clone(),
            task_run_id: self.request.task_run_id,
            tool_name: self.request.tool_name.clone(),
            requested_at: self.request.created_at,
            timeout_at: self.request.timeout_at,
            task_id: None,
            task_slug: None,
        }
    }

    /// The approval as the run's conversation and diff documents carry it:
    /// `/approvals/<id>`, added while pending and replaced once resolved.
    pub fn patch(&self) -> LogEntry {
        let request = &self.request;
        let value = serde_json::json!({
            "id": request.id,
            "task_run_id": request.task_run_id,
            "tool_name": request.tool_name,
        "rule_matches":request.rule_matches,
            "tool_input": request.tool_input,
            "created_at": request.created_at,
            "timeout_at": request.timeout_at,
            "status": self.status,
            "responded_by": self.responded_by,
        });
        let op = if self.status == ApprovalStatus::Pending {
            "add"
        } else {
            "replace"
        };
        LogEntry::JsonPatch(serde_json::json!([{
            "op": op,
            "path": format!("/approvals/{}", escape_json_pointer_segment(&request.id)),
            "value": value,
        }]))
    }
}

fn escape_json_pointer_segment(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}
