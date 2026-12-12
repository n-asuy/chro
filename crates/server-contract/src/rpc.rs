//! Shared inputs and responses for RPC endpoints.
use crate::{Run, TaskSession};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WriteWorkspaceFileRequest {
    /// Absolute path to the workspace root containing the file.
    pub abs_path: String,
    /// Path to the file relative to `abs_path`.
    pub relative_path: String,
    pub content: String,
    #[serde(default)]
    pub expected_revision: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceRootQuery {
    /// Absolute path to the workspace root being watched.
    pub abs_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskTurnsQuery {
    pub limit: Option<usize>,
    pub before: Option<Uuid>,
    pub through: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskTurnsResponse {
    pub runs: Vec<Run>,
    pub sessions: Vec<TaskSession>,
    pub has_older: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditQueuedMessageRequest {
    pub prompt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReorderSessionQueueRequest {
    /// Every waiting message, in the order they should become turns.
    pub item_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRunResolveFileQuery {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WriteTaskRunFileRequest {
    pub relative_path: String,
    pub content: String,
    #[serde(default)]
    pub expected_revision: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolveFileQuery {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplyImageQuery {
    /// The absolute path as the reply wrote it, percent-decoded.
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreviewGrantRequest {
    /// Any asset URL path of the root to preview, such as
    /// `/rpc/projects/<id>/asset/`.
    pub asset_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreviewGrant {
    /// `/rpc/preview/<capability>/`; append a root-relative path.
    pub prefix: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudStatusQuery {
    /// Only explicit user actions opt into a check while the beta is off.
    #[serde(default)]
    pub check_credentials: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudSignInAction {
    pub code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudLogCursor {
    #[serde(default)]
    pub cursor: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudMove {
    pub location: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentSignInCodeRequest {
    pub code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestRequest {
    pub session: String,
    pub events: Vec<IncomingEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IncomingEvent {
    pub event: String,
    #[serde(default)]
    pub ts: Option<String>,
    #[serde(default = "empty_object")]
    pub props: Value,
}

fn empty_object() -> Value {
    json!({})
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextRefsQuery {
    pub per: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UiStateReadQuery {
    /// The revision the caller holds: when it is current the read answers
    /// 304 Not Modified without a body.
    pub known_revision: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UiStateWriteQuery {
    /// `revision` answers with [`crate::UiStateWriteRevision`]; anything else, or
    /// nothing, with the whole state.
    pub response: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Resolution {
    /// The waiting result the choice was made about, as `waiting-result`
    /// answered it: a choice never lands on a result the person did not see.
    pub task_run_id: Uuid,
    pub choice: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentSessionQuery {
    pub agent: String,
    pub id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EmptyResponse {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudLoginResponse {
    pub started: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudLogoutResponse {
    pub signed_in: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudRepoState {
    pub path: String,
    pub commit: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudResultResponse {
    #[serde(rename = "ref")]
    pub reference: String,
    pub commit: String,
    pub nested: String,
    pub states: Vec<CloudRepoState>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudTurnRecord {
    pub task_run_id: Uuid,
    pub task_id: Uuid,
    pub snapshot: String,
    pub result: Option<String>,
    pub outcome: String,
    pub conflicts: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudResolution {
    pub outcome: String,
    pub conflicts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentSessionFile {
    pub agent: String,
    pub file_name: String,
    pub dated_dir: Option<String>,
    pub cwd: Vec<String>,
    pub content: String,
}
