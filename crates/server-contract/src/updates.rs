//! Wire additions shared by desktop, cloud machines and paired devices.
use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    BaseCodingAgent, ExecutorProfileId, LogEntry, ProjectId, RunId, RunStatus, TaskId, TaskStatus,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct QuestionToolEnvelope {
    pub question_tool_agents: Vec<String>,
    pub question_tool_disabled: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AgentLaunchSettingsEnvelope {
    pub launch_args: HashMap<String, String>,
    #[serde(flatten)]
    pub question_tool: QuestionToolEnvelope,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateAgentLaunchSettingsRequest {
    pub executor: BaseCodingAgent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_tool: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateQuestionToolRequest {
    pub executor: BaseCodingAgent,
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionDeletePlan {
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub worktrees: Vec<String>,
    #[serde(default)]
    pub uncommitted_files: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SetTaskIconRequest {
    pub icon: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct MobileAddressPreference {
    pub custom_addresses: Vec<String>,
    pub selected_custom_address: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MobileAdvertisedAddress {
    pub address: String,
    /// Open string, including `lan` and `tailnet`.
    pub kind: String,
    pub label: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MobileInterfacesResponse {
    #[serde(default)]
    pub addresses: Vec<MobileAdvertisedAddress>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct PairingOfferRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    pub rotate: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PairingOfferResponse {
    pub pairing_url: String,
    pub qr_svg: String,
    pub endpoint: String,
    pub expires_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MobileDevice {
    pub id: Uuid,
    pub name: String,
    pub paired_at: u64,
    #[serde(default)]
    pub last_seen_at: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MobileDevicesResponse {
    #[serde(default)]
    pub devices: Vec<MobileDevice>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct CloudStatus {
    pub configured: bool,
    pub signed_in: bool,
    pub message: Option<String>,
    pub email: Option<String>,
    pub busy: bool,
    pub sign_in_url: Option<String>,
    /// Open wire value so new sign-in error codes survive a round trip.
    pub error: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CloudScreenResponse {
    pub url: String,
}

/// Starts a turn on a session's cloud repository. The checkout becomes the
/// state the session's computer pushed before the agent runs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CloudStartRequest {
    pub prompt: String,
    pub executor_profile_id: ExecutorProfileId,
    #[serde(default)]
    pub resume_session_id: Option<String>,
    /// The ref the session's computer pushed the turn's starting state to,
    /// `refs/chro/sessions/<session>/snapshot/<turn>`.
    pub snapshot: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CloudStartResponse {
    pub run_id: RunId,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CloudSnapshotResponse {
    #[serde(default)]
    pub logs: Vec<LogEntry>,
    #[serde(default)]
    pub log_cursor: u64,
    pub status: RunStatus,
    #[serde(default)]
    pub settled: bool,
    #[serde(default)]
    pub approvals: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CloudDiffResponse {
    pub entry: Value,
    #[serde(default)]
    pub settled: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentSignInPrompt {
    pub url: String,
    #[serde(default)]
    pub user_code: Option<String>,
    #[serde(default)]
    pub needs_code: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentSignInFlow {
    /// Open string: starting, waiting, verifying, signed_in, failed, cancelled.
    pub phase: String,
    #[serde(default)]
    pub prompt: Option<AgentSignInPrompt>,
    #[serde(default)]
    pub error: Option<String>,
}

impl AgentSignInFlow {
    pub fn in_progress(&self) -> bool {
        matches!(self.phase.as_str(), "starting" | "waiting" | "verifying")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentSignInStatus {
    pub agent: String,
    pub signed_in: bool,
    #[serde(default)]
    pub flow: Option<AgentSignInFlow>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentSignInStatusResponse {
    #[serde(default)]
    pub agents: Vec<AgentSignInStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentSignInFlowResponse {
    pub flow: AgentSignInFlow,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionListItem {
    pub id: TaskId,
    pub project_id: ProjectId,
    pub title: String,
    pub status: TaskStatus,
    pub branch: Option<String>,
    pub worktree_deleted: bool,
    pub active_session_id: Option<Uuid>,
    pub awaiting_input: bool,
    pub updated_at: DateTime<Utc>,
    pub last_executor: Option<String>,
    pub last_summary: Option<String>,
    pub note: Option<String>,
    pub forked_from_title: Option<String>,
    pub delegated_from_id: Option<TaskId>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionPage {
    pub sessions: Vec<SessionListItem>,
    pub total: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionListQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
    /// Comma-separated project identifiers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_ids: Option<String>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,
    /// Comma-separated task identifiers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ids: Option<String>,
    pub sort: String,
    pub offset: usize,
    pub limit: usize,
}

impl Default for SessionListQuery {
    fn default() -> Self {
        Self {
            project_id: None,
            project_ids: None,
            archived: false,
            q: None,
            ids: None,
            sort: "recent".into(),
            offset: 0,
            limit: 50,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ArchivedWorktreeUsage {
    pub path: String,
    pub archived_at: DateTime<Utc>,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KeptWorktree {
    #[serde(flatten)]
    pub worktree: ArchivedWorktreeUsage,
    /// Tagged object with `kind` and its associated diagnostic fields.
    pub reason: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ArchivedWorktreeReport {
    pub checked_at: DateTime<Utc>,
    pub limit_bytes: Option<u64>,
    pub total_bytes: u64,
    pub worktree_count: usize,
    pub removed: Vec<ArchivedWorktreeUsage>,
    pub kept: Vec<KeptWorktree>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ArchivedWorktreesEnvelope {
    pub limit_gb: u32,
    /// Archive a session, and remove its worktree, as soon as it merges.
    #[serde(default)]
    pub auto_archive_after_merge: bool,
    #[serde(default)]
    pub report: Option<ArchivedWorktreeReport>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateArchivedWorktreeLimitRequest {
    pub limit_gb: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateMergeAutoArchiveRequest {
    pub enabled: bool,
}

/// Window held by the session-list stream. Limits are per project; explicit
/// includes keep a selected session visible outside that window.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionListWindowQuery {
    pub sort: String,
    pub limit: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_limits: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include: Option<String>,
}

impl Default for SessionListWindowQuery {
    fn default() -> Self {
        Self {
            sort: "recent".into(),
            limit: 10,
            project_limits: None,
            include: None,
        }
    }
}
