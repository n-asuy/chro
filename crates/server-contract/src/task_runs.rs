use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    AssetQuery, BinaryBody, BranchInfo, ContextRefRequest, ExecutorProfileId, ImageUploadMultipart,
    NoContent, ProjectEntriesEnvelope, ProjectRecord, Run, RunId, RunStatus, Task, TaskId,
    TaskMerge,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum LogEntry {
    Stdout(String),
    Stderr(String),
    JsonPatch(Value),
    SessionId(String),
    UiEvent(UiEventPayload),
    UserPrompt(String),
    Finished,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiEventKind {
    OpenSettings,
    /// An automation was created, changed, read or deleted, by any client.
    AutomationsChanged,
    /// Settings changed outside the app's own settings screens (`chro
    /// settings set`); windows reload them.
    SettingsChanged,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UiEventPayload {
    pub kind: UiEventKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExecutionEnvelope {
    pub execution: ExecutionProcessRecord,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskRunsResponse {
    pub runs: Vec<Run>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CreateTaskRunRequest {
    pub task_id: TaskId,
    pub executor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateGitRequest {
    pub branch: Option<String>,
    pub target_branch: Option<String>,
    pub container_ref: Option<String>,
    pub workspace_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StartExecutionProcessRequest {
    pub task_attempt_id: Uuid,
    pub run_reason: Option<String>,
    pub executor: Option<String>,
    pub resume_session_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StartExecutionSessionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_location: Option<crate::ExecutionLocation>,
    pub prompt: String,
    pub workspace_path: String,
    pub resume_session_id: Option<String>,
    pub force_new_attempt: Option<bool>,
    pub task_id: Option<TaskId>,
    pub executor_profile_id: Option<ExecutorProfileId>,
    pub image_ids: Option<Vec<Uuid>>,
    pub use_worktree: Option<bool>,
    pub target_branch: Option<String>,
    #[serde(default)]
    pub selected_skill_ids: Vec<String>,
    #[serde(default)]
    pub context_refs: Vec<ContextRefRequest>,
}

pub type StartExecutionSessionResponse = crate::StartedExecution;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateStatusRequest {
    pub status: RunStatus,
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppendLogsRequest {
    pub entries: Vec<LogEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskRunLogsResponse {
    pub entries: Vec<LogEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskTranscriptResponse {
    pub task_id: TaskId,
    pub markdown: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskRunSelector {
    pub run: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskDiffResponse {
    pub task_id: TaskId,
    pub task_run_id: RunId,
    pub branch_name: Option<String>,
    pub target_branch: Option<String>,
    pub status: RunStatus,
    pub before_head_commit: Option<String>,
    pub after_head_commit: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ForkWorkspace {
    Same,
    NewWorktree,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ForkRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<ForkWorkspace>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ForkMode {
    Native,
    Digest,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ForkResponse {
    pub task: Task,
    pub mode: ForkMode,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DelegateRequest {
    pub prompt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DelegateResponse {
    pub task: Task,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiffStreamQuery {
    pub stats_only: Option<bool>,
    #[serde(default)]
    pub scope: log_types::DiffScope,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MergeTaskRunRequest {
    pub commit_message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MergeTaskRunResponse {
    pub merge_commit: String,
    pub target_branch: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RebaseTaskRunRequest {
    pub new_base_branch: String,
    pub old_base_branch: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RebaseTaskRunResponse {
    pub success: bool,
    pub new_base_branch: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskRunBranchListResponse {
    pub branches: Vec<BranchInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConflictOp {
    Rebase,
    Merge,
    CherryPick,
    Revert,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BranchStatusResponse {
    #[serde(default)]
    pub has_changes_to_merge: Option<bool>,
    pub commits_ahead: Option<usize>,
    pub commits_behind: Option<usize>,
    pub target_branch: Option<String>,
    pub is_rebase_in_progress: bool,
    pub merges: Vec<TaskMerge>,
    pub conflicted_files: Vec<String>,
    pub conflict_op: Option<ConflictOp>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskRunFileQuery {
    pub relative_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskRunFileEnvelope {
    pub file: TaskRunFileResponse,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskRunFileResponse {
    pub relative_path: String,
    pub content: String,
    pub size: u64,
    pub truncated: bool,
    pub modified_at: Option<String>,
    #[serde(default)]
    pub revision: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskRunAbsolutePathResponse {
    pub absolute_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskRunRevealRequest {
    pub relative_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskRunEntriesQuery {
    pub relative_path: Option<String>,
    #[serde(default)]
    pub recursive: bool,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskRunWithTaskResponse {
    pub task_run: Run,
    pub task: Task,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskRunTaskProjectResponse {
    pub task_run: Run,
    pub task: Task,
    pub project: ProjectRecord,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExecutionProcessRecord {
    pub id: RunId,
    pub task_attempt_id: Uuid,
    pub run_reason: Option<String>,
    pub status: RunStatus,
    pub exit_code: Option<i32>,
    pub executor: Option<String>,
    pub resume_from_session_id: Option<String>,
    pub before_head_commit: Option<String>,
    pub after_head_commit: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRunBinaryFileResponse(pub BinaryBody);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRunAssetRequest {
    pub run_id: RunId,
    pub relative_path: String,
    pub query: AssetQuery,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRunAssetResponse(pub BinaryBody);

pub type TaskRunImageUploadMultipart = ImageUploadMultipart;
pub type TaskImageUploadMultipart = ImageUploadMultipart;
pub type CancelExecutionResponse = NoContent;
pub type AbortConflictsResponse = NoContent;
pub type AppendLogsResponse = NoContent;
pub type RevealTaskRunResponse = NoContent;
pub type MarkWorktreeDeletedResponse = NoContent;
pub type TaskRunEntriesResponse = ProjectEntriesEnvelope;
pub type TaskRunIdBySessionResponse = Option<RunId>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRunDiffStream;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_entries_match_the_original_adjacent_tagged_shape() {
        assert_eq!(
            serde_json::to_value(LogEntry::Stdout("hello".into())).unwrap(),
            serde_json::json!({"type": "stdout", "payload": "hello"})
        );
        assert_eq!(
            serde_json::to_value(LogEntry::Finished).unwrap(),
            serde_json::json!({"type": "finished"})
        );
    }

    #[test]
    fn fork_workspace_is_omitted_for_scratch_chats_and_explicit_for_git() {
        assert_eq!(
            serde_json::to_value(ForkRequest { workspace: None }).unwrap(),
            serde_json::json!({})
        );
        assert_eq!(
            serde_json::to_value(ForkRequest {
                workspace: Some(ForkWorkspace::NewWorktree),
            })
            .unwrap(),
            serde_json::json!({"workspace": "new_worktree"})
        );
    }
}

#[cfg(test)]
mod diff_scope_tests {
    use super::*;
    #[test]
    fn legacy_branch_default_and_strict_scope_values() {
        let old: DiffStreamQuery =
            serde_json::from_value(serde_json::json!({"stats_only":true})).unwrap();
        assert_eq!(old.scope, crate::DiffScope::Branch);
        for scope in ["session", "branch"] {
            assert!(
                serde_json::from_value::<DiffStreamQuery>(serde_json::json!({"scope":scope}))
                    .is_ok()
            );
        }
        assert!(
            serde_json::from_value::<DiffStreamQuery>(serde_json::json!({"scope":"future"}))
                .is_err()
        );
    }
}
