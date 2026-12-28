use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BranchInfo {
    pub name: String,
    pub is_current: bool,
    pub is_remote: bool,
    pub last_commit_timestamp: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GitStatus {
    pub staged: Vec<FileChange>,
    pub modified: Vec<FileChange>,
    pub untracked: Vec<String>,
    pub has_changes: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FileChange {
    pub path: String,
    pub status: FileChangeStatus,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FileChangeStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChange,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DecorationStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChange,
    Untracked,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitDecorations {
    pub files: BTreeMap<String, DecorationStatus>,
    pub folders: BTreeMap<String, DecorationStatus>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum NodeKind {
    File,
    Directory,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChangedFileNode {
    pub id: String,
    pub name: String,
    pub display_name: String,
    pub path: String,
    #[serde(rename = "type")]
    pub node_type: NodeKind,
    pub relative_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<ChangedFileNode>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_children: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_hydrated: Option<bool>,
}

pub use log_types::{Diff, DiffChangeKind};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GitStatusResponse {
    pub status: GitStatus,
    pub current_branch: Option<String>,
    pub commits_ahead: usize,
    pub commits_behind: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DecoratedTreeResponse {
    pub status: GitStatus,
    pub decorations: GitDecorations,
    pub changed_files_tree: Vec<ChangedFileNode>,
    pub current_branch: Option<String>,
    pub commits_ahead: usize,
    pub commits_behind: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BranchListResponse {
    pub branches: Vec<BranchInfo>,
    pub is_repository: bool,
    #[serde(default)]
    pub default_branch: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CurrentBranchQuery {
    /// Explicit opt-in keeps ordinary branch reads local.
    #[serde(default)]
    pub include_pull_request: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CurrentBranchResponse {
    pub branch: Option<String>,
    /// Absent for ordinary reads, no PR, or an unavailable GitHub CLI/network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<GitPullRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CommitResponse {
    pub commit_sha: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkingDiffEntry {
    pub path: String,
    pub diff: Diff,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkingDiffResponse {
    pub diffs: Vec<WorkingDiffEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StageRequest {
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UnstageRequest {
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CommitRequest {
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GenerateCommitMessageRequest {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GenerateCommitMessageResponse {
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscardFilesRequest {
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiffQuery {
    pub base: Option<String>,
}

/// Why a Git operation was refused, decided by the server where Git's own
/// error is still typed. Clients choose their copy from this and never from
/// the message text, which carries transport and status wording.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GitFailure {
    /// The checkout has uncommitted changes the operation would overwrite.
    WorktreeDirty,
    /// The operation stopped on conflicting changes.
    MergeConflict,
    RebaseInProgress,
    /// The branch has nothing the target does not already contain.
    NothingToMerge,
    /// The target moved ahead of the branch, so a merge needs a rebase first.
    BranchesDiverged,
    /// A forked session with no commits of its own would only lose its
    /// starting point by rebasing.
    ForkHasNoCommits,
    NotRepository,
    NoUpstream,
    /// The remote has commits the push does not include.
    PushRejected,
    AuthFailed,
    PermissionDenied,
    RepositoryNotFound,
    RemoteUnreachable,
    Network,
}

impl GitFailure {
    /// Failures that describe the repository's state rather than a bad
    /// request or an unreachable remote.
    pub const fn is_state_conflict(self) -> bool {
        matches!(
            self,
            Self::WorktreeDirty
                | Self::MergeConflict
                | Self::RebaseInProgress
                | Self::NothingToMerge
                | Self::BranchesDiverged
                | Self::ForkHasNoCommits
                | Self::PushRejected
        )
    }
}

/// Body of a refused RPC request: `{"error": {"message", "git"?}}`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RpcErrorBody {
    pub error: RpcError,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RpcError {
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<GitFailure>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GitPullRequest {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: String,
    #[serde(default)]
    pub checks: Vec<PullRequestCheck>,
    #[serde(default)]
    pub threads: Vec<PullRequestThread>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestCheck {
    pub id: String,
    pub name: String,
    pub status: String,
    pub url: Option<String>,
    pub summary: String,
    #[serde(default)]
    pub annotations: Vec<CheckDiagnostic>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckDiagnostic {
    pub path: String,
    pub line: usize,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestThread {
    pub id: String,
    pub resolved: bool,
    pub outdated: bool,
    pub path: String,
    pub line: Option<usize>,
    pub side: String,
    pub comments: Vec<PullRequestComment>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PullRequestComment {
    pub author: String,
    pub body: String,
    pub url: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_git_refusal_names_its_failure_beside_the_message() {
        let body = RpcErrorBody {
            error: RpcError {
                message: "worktree has uncommitted changes: a.rs".into(),
                git: Some(GitFailure::WorktreeDirty),
            },
        };
        let value = serde_json::to_value(&body).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"error": {
                "message": "worktree has uncommitted changes: a.rs",
                "git": "worktree_dirty"
            }})
        );
        assert_eq!(serde_json::from_value::<RpcErrorBody>(value).unwrap(), body);
        let plain: RpcErrorBody =
            serde_json::from_value(serde_json::json!({"error": {"message": "x"}})).unwrap();
        assert_eq!(plain.error.git, None);
    }

    #[test]
    fn git_responses_retain_the_original_mixed_naming_rules() {
        let response = GitStatusResponse {
            status: GitStatus {
                staged: vec![FileChange {
                    path: "src/lib.rs".into(),
                    status: FileChangeStatus::TypeChange,
                }],
                modified: Vec::new(),
                untracked: Vec::new(),
                has_changes: true,
            },
            current_branch: Some("main".into()),
            commits_ahead: 1,
            commits_behind: 2,
        };
        let value = serde_json::to_value(response).unwrap();
        assert_eq!(value["currentBranch"], "main");
        assert_eq!(value["status"]["hasChanges"], true);
        assert_eq!(value["status"]["staged"][0]["status"], "typechange");
    }
}
