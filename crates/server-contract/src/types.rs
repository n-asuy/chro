use std::fmt;

use chrono::{DateTime, Utc};
use serde::{de::Visitor, Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use uuid::Uuid;

macro_rules! wire_id {
    ($name:ident) => {
        #[derive(
            Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord,
        )]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl $name {
            pub const fn from_uuid(value: Uuid) -> Self {
                Self(value)
            }

            pub const fn into_uuid(self) -> Uuid {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(formatter)
            }
        }

        impl std::str::FromStr for $name {
            type Err = uuid::Error;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                value.parse().map(Self)
            }
        }

        impl From<Uuid> for $name {
            fn from(value: Uuid) -> Self {
                Self(value)
            }
        }

        impl From<$name> for Uuid {
            fn from(value: $name) -> Self {
                value.0
            }
        }
    };
}

wire_id!(ProjectId);
wire_id!(TaskId);
wire_id!(RunId);
wire_id!(MergeId);
wire_id!(ExecutorSessionId);
wire_id!(AgentProfileId);
wire_id!(TaskDraftId);
wire_id!(AutomationId);
wire_id!(AutomationRunId);
wire_id!(RemoteHostId);

macro_rules! lossless_wire_enum {
    ($name:ident { $($variant:ident => $wire:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub enum $name {
            $($variant,)+
            Other(String),
        }

        impl $name {
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => $wire,)+
                    Self::Other(value) => value,
                }
            }
        }

        impl Serialize for $name {
            fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
            where
                S: Serializer,
            {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                struct StringVisitor;
                impl Visitor<'_> for StringVisitor {
                    type Value = String;

                    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                        formatter.write_str("a string enum value")
                    }

                    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
                    where
                        E: serde::de::Error,
                    {
                        Ok(value.to_string())
                    }
                }
                let value = deserializer.deserialize_str(StringVisitor)?;
                Ok(match value.as_str() {
                    $($wire => Self::$variant,)+
                    _ => Self::Other(value),
                })
            }
        }
    };
}

lossless_wire_enum!(TaskStatus {
    Pending => "pending",
    InProgress => "in_progress",
    Completed => "completed",
    Failed => "failed",
    Cancelled => "cancelled",
});

lossless_wire_enum!(RunStatus {
    Pending => "pending",
    Running => "running",
    Completed => "completed",
    Failed => "failed",
    Cancelled => "cancelled",
});

lossless_wire_enum!(ExecutionMode {
    Local => "local",
    Remote => "remote",
});

lossless_wire_enum!(TaskMessageMode {
    Auto => "auto",
    New => "new",
});

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HealthResponse {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running_turns: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected_clients: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub draining: bool,
}

pub const REQUIRED_CAPABILITIES: &[&str] = &["revision-writes", "typed-rpc"];

impl HealthResponse {
    pub fn current() -> Self {
        Self {
            status: "ok".into(),
            contract_revision: Some(crate::CONTRACT_REV.into()),
            version: None,
            runtime_id: None,
            pid: None,
            started_at: None,
            running_turns: None,
            connected_clients: None,
            draining: false,
            capabilities: REQUIRED_CAPABILITIES
                .iter()
                .map(|value| (*value).into())
                .collect(),
        }
    }

    pub fn supports_current_contract(&self) -> bool {
        self.status == "ok"
            && self.contract_revision.as_deref() == Some(crate::CONTRACT_REV)
            && REQUIRED_CAPABILITIES
                .iter()
                .all(|capability| self.capabilities.iter().any(|value| value == capability))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Project {
    pub id: ProjectId,
    pub slug: Option<String>,
    pub name: String,
    pub git_repo_path: String,
    pub setup_script: Option<String>,
    pub dev_script: Option<String>,
    pub cleanup_script: Option<String>,
    pub copy_files: Option<String>,
    #[serde(default)]
    pub badge_color: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Holds general-purpose chats rather than a repository. Older builds
    /// keyed their chats on other roots, so several projects can be General.
    pub is_general: bool,
    /// The General project new chats are created in: the one keyed on this
    /// server's chats root. Implies `is_general`. Clients pick a chat
    /// destination by this flag, never by `is_general` alone.
    #[serde(default)]
    pub is_current_general: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectsEnvelope {
    pub projects: Vec<Project>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ContextRefRequest {
    pub kind: String,
    pub task_id: Option<String>,
    pub target_task_id: Option<String>,
    pub session_id: Option<String>,
    pub target_session_id: Option<String>,
    pub path: Option<String>,
    pub branch: Option<String>,
    pub mode: Option<String>,
    pub label: Option<String>,
    pub metadata: Option<Value>,
}

lossless_wire_enum!(LedgerOutcome { Merged => "merged", Completed => "completed", Failed => "failed", Archived => "archived" });

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Task {
    pub id: TaskId,
    pub slug: Option<String>,
    pub project_id: ProjectId,
    pub parent_task_id: Option<TaskId>,
    pub title: String,
    #[serde(default)]
    pub title_pinned: bool,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub archived_at: Option<DateTime<Utc>>,
    pub description: Option<String>,
    pub status: TaskStatus,
    pub due_at: Option<DateTime<Utc>>,
    pub branch: Option<String>,
    pub worktree_path: Option<String>,
    /// Legacy directory address retained for records shared with older clients.
    #[serde(default)]
    pub home_dir: Option<String>,
    pub worktree_deleted: bool,
    pub active_session_id: Option<Uuid>,
    pub awaiting_input: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub sort_order: i32,
    pub last_executor: Option<String>,
    pub last_summary: Option<String>,
    pub forked_from_title: Option<String>,
    pub delegated_from_title: Option<String>,
    #[serde(default)]
    pub delegated_from_id: Option<TaskId>,
    /// Short status line the session's agent or a person set. `None` until
    /// someone sets it, and on servers that predate it.
    #[serde(default)]
    pub note: Option<String>,
    /// Where the session's latest merge stands. `None` without one, and on
    /// servers that predate it.
    #[serde(default)]
    pub merge_state: Option<SessionMergeState>,
    /// Why the session was archived; `None` while it is not archived, and on
    /// servers that predate it.
    #[serde(default)]
    pub archive_reason: Option<ArchiveReason>,
}

/// Where a session's latest merge stands.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionMergeState {
    /// Its pull request is open.
    Open,
    /// Its pull request, or chro's own merge, landed.
    Merged,
    /// A state this client does not know.
    #[serde(other)]
    Unknown,
}

/// Why a session was archived.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveReason {
    /// A person archived it.
    Manual,
    /// Its work merged.
    Merged,
    /// A reason this client does not know.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskEnvelope {
    pub task: Task,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CreateTaskRequest {
    pub project_id: ProjectId,
    pub title: Option<String>,
    pub description: Option<String>,
    pub prompt: Option<String>,
    #[serde(default)]
    pub context_refs: Vec<ContextRefRequest>,
}

impl CreateTaskRequest {
    pub fn titled(project_id: ProjectId, title: impl Into<String>) -> Self {
        Self {
            project_id,
            title: Some(title.into()),
            description: None,
            prompt: None,
            context_refs: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SendTaskMessageRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_location: Option<String>,
    pub prompt: String,
    #[serde(default)]
    pub mode: TaskMessageMode,
    pub executor_profile_id: Option<Value>,
    pub image_ids: Option<Vec<Uuid>>,
    pub use_worktree: Option<bool>,
    pub target_branch: Option<String>,
    #[serde(default)]
    pub selected_skill_ids: Vec<String>,
    #[serde(default)]
    pub context_refs: Vec<ContextRefRequest>,
}

impl SendTaskMessageRequest {
    pub fn auto(prompt: impl Into<String>) -> Self {
        Self {
            execution_location: None,
            prompt: prompt.into(),
            mode: TaskMessageMode::Auto,
            executor_profile_id: None,
            image_ids: None,
            use_worktree: None,
            target_branch: None,
            selected_skill_ids: Vec::new(),
            context_refs: Vec::new(),
        }
    }
}

#[allow(clippy::derivable_impls)]
impl Default for TaskMessageMode {
    fn default() -> Self {
        Self::Auto
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StartedExecution {
    pub execution_id: Uuid,
    pub task_run_id: RunId,
    pub task_id: TaskId,
    pub project_id: ProjectId,
    pub executor_session_id: Uuid,
    pub task_slug: Option<String>,
    pub task_run_slug: Option<String>,
}

/// `Run::run_reason` of a turn chro started to hand a session the reports of
/// the sessions it delegated to: its prompt is the report, not the user's words.
pub const DELEGATION_REPORT_RUN: &str = "delegation-report";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Run {
    #[serde(default)]
    pub stop_requested_at: Option<DateTime<Utc>>,
    pub id: RunId,
    pub slug: Option<String>,
    pub task_id: TaskId,
    pub execution_mode: ExecutionMode,
    pub status: RunStatus,
    pub run_reason: Option<String>,
    pub executor_action: Option<String>,
    pub executor_action_type: Option<String>,
    pub exit_code: Option<i32>,
    pub dropped: bool,
    pub before_head_commit: Option<String>,
    pub after_head_commit: Option<String>,
    pub branch_name: Option<String>,
    pub target_branch: Option<String>,
    pub container_ref: Option<String>,
    pub workspace_path: Option<String>,
    pub executor_label: Option<String>,
    pub resume_session_id: Option<String>,
    pub worktree_deleted: bool,
    pub executor_job_id: Option<String>,
    pub s3_prefix: Option<String>,
    pub logs_uri: Option<String>,
    pub summary_uri: Option<String>,
    pub diffs_prefix: Option<String>,
    pub logs_retrieval_failed: bool,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Why chro failed the run itself; the conversation's last entry says so.
    #[serde(default)]
    pub failure: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskRunEnvelope {
    pub task_run: Run,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskRunsEnvelope {
    pub runs: Vec<Run>,
}

/// How many runs a run-stream window opens with, and a turn page reads.
pub const TURN_PAGE_SIZE: usize = 50;

/// What a windowed run stream holds at [`crate::RUN_WINDOW_PATH`].
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunWindowMeta {
    /// The task has runs older than the window.
    pub has_older: bool,
}

/// Where a page of a task's turns begins, reading newest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TurnPageStart {
    Newest,
    /// Just older than this run.
    Before(RunId),
    /// At this run.
    Through(RunId),
}

/// One page of a task's turns: runs newest first, the sessions that
/// prompted them, and whether older runs exist.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskTurnsPage {
    pub runs: Vec<Run>,
    pub sessions: Vec<crate::TaskSession>,
    pub has_older: bool,
}

pub fn latest_run(runs: &[Run]) -> Option<&Run> {
    runs.iter().max_by_key(|run| run.created_at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_enum_values_round_trip_without_information_loss() {
        let status: TaskStatus = serde_json::from_str("\"paused_by_policy\"").unwrap();
        assert_eq!(status, TaskStatus::Other("paused_by_policy".into()));
        assert_eq!(
            serde_json::to_string(&status).unwrap(),
            "\"paused_by_policy\""
        );
    }

    #[test]
    fn task_fixture_preserves_every_baseline_field() {
        let fixture = serde_json::json!({
            "id": Uuid::nil(), "slug": "task", "project_id": Uuid::nil(),
            "parent_task_id": null, "title": "port", "description": null,
            "status": "pending", "due_at": null, "branch": null,
            "worktree_path": null, "worktree_deleted": false,
            "active_session_id": null, "awaiting_input": false,
            "created_at": "2026-07-19T00:00:00Z", "updated_at": "2026-07-19T00:00:00Z",
            "sort_order": 0, "last_executor": null, "last_summary": null,
            "forked_from_title": "source", "delegated_from_title": null
        });
        let task: Task = serde_json::from_value(fixture.clone()).unwrap();
        assert_eq!(task.forked_from_title.as_deref(), Some("source"));
        assert_eq!(task.delegated_from_id, None);
        let mut expected = fixture;
        // Current server records include these keys even when they are unset.
        for key in [
            "delegated_from_id",
            "icon",
            "archived_at",
            "home_dir",
            "note",
            "merge_state",
            "archive_reason",
        ] {
            expected[key] = serde_json::Value::Null;
        }
        expected["title_pinned"] = serde_json::Value::Bool(false);
        assert_eq!(serde_json::to_value(task).unwrap(), expected);
    }
}

#[cfg(test)]
#[test]
fn legacy_health_omits_unavailable_runtime_fields() {
    let legacy = serde_json::json!({"status": "ok"});
    let response: HealthResponse = serde_json::from_value(legacy.clone()).unwrap();
    assert!(!response.draining);
    assert_eq!(response.running_turns, None);
    assert_eq!(serde_json::to_value(response).unwrap(), legacy);
}
