use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    AgentProfileId, ExecutorSessionId, LogEntry, ProjectId, RunId, RunStatus, Task, TaskDraftId,
    TaskId,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionEnvelope {
    pub session: ExecutorSessionRecord,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionsResponse {
    pub sessions: Vec<SessionSummaryEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TasksResponse {
    pub tasks: Vec<Task>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CreateSessionRequest {
    pub task_attempt_id: RunId,
    pub execution_process_id: RunId,
    pub prompt: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateExternalSessionRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceSessionsQuery {
    pub workspace_path: Option<String>,
    pub project_id: Option<ProjectId>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExecutorSessionRecord {
    pub id: ExecutorSessionId,
    pub task_attempt_id: RunId,
    pub execution_process_id: RunId,
    pub session_id: Option<String>,
    pub prompt: Option<String>,
    pub summary: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionSummaryEntry {
    pub executor_session_id: ExecutorSessionId,
    pub session_id: Option<String>,
    pub prompt: Option<String>,
    pub summary: Option<String>,
    pub task_id: TaskId,
    pub task_title: String,
    pub task_attempt_id: RunId,
    pub execution_process_id: RunId,
    pub status: RunStatus,
    pub exit_code: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A message waiting in a session's queue. Queued from the terminal or by
/// agents while a turn runs; it becomes the next turn when the session is idle
/// again.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionQueueItem {
    pub id: uuid::Uuid,
    pub task_id: TaskId,
    pub prompt: String,
    /// Place in the queue: lower goes first.
    #[serde(default)]
    pub seq: i64,
    pub created_at: DateTime<Utc>,
}

/// What became of a message the composer wrote while a turn ran.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueueTaskMessageResponse {
    /// False when the session was idle and the message started a turn at once.
    pub queued: bool,
    /// The message's 1-based place in the queue, when it waits.
    pub position: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SendQueuedMessageNowResponse {
    /// False if the stopped turn was still winding down; the message then
    /// waits at the front and starts as soon as it ends.
    pub started: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskSession {
    pub id: ExecutorSessionId,
    pub task_id: TaskId,
    pub task_run_id: Option<RunId>,
    pub agent_profile_id: AgentProfileId,
    pub external_session_id: Option<String>,
    pub prompt: Option<String>,
    pub summary: Option<String>,
    pub handoff_from_session_id: Option<ExecutorSessionId>,
    pub worktree_commit: Option<String>,
    pub state_snapshot: Option<Value>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DraftType {
    Initial,
    Retry,
    FollowUp,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskDraft {
    pub id: TaskDraftId,
    pub task_id: TaskId,
    pub retry_task_run_id: Option<RunId>,
    pub draft_type: DraftType,
    pub prompt: Option<String>,
    pub image_ids: Option<String>,
    pub queued: bool,
    pub sending: bool,
    pub version: i32,
    pub variant: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskDraftEventValue {
    #[serde(flatten)]
    pub draft: TaskDraft,
    pub project_id: ProjectId,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UiEventRequest {
    pub kind: crate::UiEventKind,
    #[serde(default)]
    pub data: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceFileEventType {
    Created,
    Modified,
    Deleted,
    Renamed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceFileEvent {
    pub event_type: WorkspaceFileEventType,
    pub relative_path: String,
    pub is_directory: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StreamProjectQuery {
    /// Project UUID or name, resolved by the server.
    pub project_id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct StreamTasksQuery {
    /// Omit to stream the cross-project inbox.
    pub project_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunWindowQuery {
    /// Newest runs to include initially; validated by the stream source.
    pub window: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEventStream(pub LogEntry);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceFileEventStream(pub WorkspaceFileEvent);

#[derive(Debug, Clone, PartialEq)]
pub struct TaskSessionPatchStream(pub TaskSession);

#[derive(Debug, Clone, PartialEq)]
pub struct TaskDraftPatchStream(pub TaskDraftEventValue);

pub type TriggerUiEventResponse = crate::NoContent;
pub type UpdateExternalSessionResponse = crate::NoContent;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_events_use_the_original_snake_case_payload() {
        let value = serde_json::to_value(WorkspaceFileEvent {
            event_type: WorkspaceFileEventType::Modified,
            relative_path: "src/lib.rs".into(),
            is_directory: false,
        })
        .unwrap();
        assert_eq!(value["event_type"], "modified");
        assert_eq!(value["relative_path"], "src/lib.rs");
    }
}
