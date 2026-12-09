use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{MergeId, TaskId};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MergeType {
    Direct,
    Pr,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MergeStatus {
    Open,
    Merged,
    Closed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskMerge {
    pub id: MergeId,
    pub task_id: TaskId,
    pub merge_type: MergeType,
    pub target_branch_name: Option<String>,
    pub merge_commit: Option<String>,
    pub pr_number: Option<i64>,
    pub pr_url: Option<String>,
    pub pr_status: Option<MergeStatus>,
    pub pr_merged_at: Option<DateTime<Utc>>,
    pub pr_merge_commit_sha: Option<String>,
    pub created_at: DateTime<Utc>,
    pub reverted_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MergeEnvelope {
    pub merge: TaskMerge,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MergeListResponse {
    pub merges: Vec<TaskMerge>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CreateMergeRequest {
    Direct {
        task_id: TaskId,
        target_branch: String,
        merge_commit: String,
    },
    Pr {
        task_id: TaskId,
        target_branch: String,
        pr_number: i64,
        pr_url: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateMergeStatusRequest {
    pub status: MergeStatus,
    pub merge_commit_sha: Option<String>,
}
