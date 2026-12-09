use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{ApprovalRequest, RunId, TaskId, TaskStatus};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskContextRef {
    pub id: Uuid,
    pub task_id: TaskId,
    pub task_session_id: Option<Uuid>,
    pub task_run_id: Option<RunId>,
    pub kind: String,
    pub target_task_id: Option<TaskId>,
    pub target_session_id: Option<Uuid>,
    pub path: Option<String>,
    pub branch: Option<String>,
    pub mode: String,
    pub label: Option<String>,
    pub metadata_json: Option<String>,
    pub sort_order: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskContextRefsEnvelope {
    pub refs: Vec<TaskContextRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateTaskStatusRequest {
    pub status: TaskStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateTaskTitleRequest {
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskLastMessageResponse {
    pub user: Option<String>,
    pub assistant: Option<String>,
}

/// One user-authored conversation turn in a task, newest first when returned
/// by [`TaskExchangeTurnsResponse`]. The prompt is a bounded one-line preview;
/// the full exchange is fetched lazily by session id.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskExchangeTurn {
    pub session_id: Uuid,
    pub user: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskExchangeTurnsResponse {
    pub turns: Vec<TaskExchangeTurn>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskPendingQuestionResponse {
    pub approval: Option<ApprovalRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReorderEntry {
    pub id: TaskId,
    pub sort_order: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReorderTasksRequest {
    pub tasks: Vec<ReorderEntry>,
}
