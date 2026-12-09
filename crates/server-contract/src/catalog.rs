use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

pub const SOURCE_COMMIT: &str = "0583d857c6b83a24d577270741de523ae943e15c";
pub const SERVER_VERSION: &str = env!("CHRO_RELEASE_VERSION");
pub const CONTRACT_REV: &str = "chro-orig-0583d85";

const INVENTORY_JSON: &str = include_str!("../data/contract-inventory.json");

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl HttpMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    Http,
    Websocket,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum SupportLevel {
    Typed,
    LosslessRaw,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RouteSpec {
    pub method: HttpMethod,
    pub path: String,
    pub transport: Transport,
    pub handler: String,
    pub source: String,
    pub parent_ids: Vec<String>,
    pub request_body_type: Option<String>,
    pub response_body_type: Option<String>,
    pub path_type: Option<String>,
    pub query_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContractCatalog {
    pub schema_version: u32,
    pub baseline_commit: String,
    pub contract_revision: String,
    pub routes: Vec<RouteSpec>,
    pub source_files: Vec<ContractSourceFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContractSourceFile {
    pub path: String,
    pub git_object: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TypedRouteBinding {
    pub method: HttpMethod,
    pub path: &'static str,
    pub request_type: &'static str,
    pub response_type: &'static str,
}

pub const TYPED_ROUTE_BINDINGS: &[TypedRouteBinding] = &[
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/projects/:project_id/tree",
        request_type: "ProjectId",
        response_type: "TreeResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/projects/:project_id/tree-events",
        request_type: "ProjectId",
        response_type: "String",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/projects/:project_id/directory-agent",
        request_type: "DirectoryAgentQuery",
        response_type: "DirectoryAgentResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/health",
        request_type: "()",
        response_type: "HealthResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/projects",
        request_type: "()",
        response_type: "ProjectsEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/projects/ensure",
        request_type: "EnsureProjectRequest",
        response_type: "ProjectEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/projects/general",
        request_type: "()",
        response_type: "ProjectEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/projects/:project_id",
        request_type: "()",
        response_type: "ProjectEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/projects/:project_id/asset/*relative_path",
        request_type: "AssetQuery",
        response_type: "BinaryBody",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/projects/:project_id/binary-file",
        request_type: "ProjectFileQuery",
        response_type: "BinaryBody",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/projects/:project_id/binary-file",
        request_type: "WriteBinaryFileMultipart",
        response_type: "WriteBinaryFileResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/projects/:project_id/copy",
        request_type: "CopyEntryRequest",
        response_type: "CopyEntryResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/projects/:project_id/directory",
        request_type: "CreateDirectoryRequest",
        response_type: "CreateDirectoryResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/projects/:project_id/entries",
        request_type: "ProjectEntriesQuery",
        response_type: "ProjectEntriesEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Delete,
        path: "/rpc/projects/:project_id/file",
        request_type: "ProjectFileQuery",
        response_type: "DeleteProjectFileResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/projects/:project_id/file",
        request_type: "ProjectFileQuery",
        response_type: "ProjectFileEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Put,
        path: "/rpc/projects/:project_id/file",
        request_type: "WriteProjectFileRequest",
        response_type: "ProjectFileEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/projects/:project_id/media",
        request_type: "MediaQuery",
        response_type: "MediaEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/projects/:project_id/rename",
        request_type: "RenameEntryRequest",
        response_type: "RenameEntryResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/projects/:project_id/reveal-in-finder",
        request_type: "RevealInFinderRequest",
        response_type: "NoContent",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/projects/:project_id/search",
        request_type: "ProjectSearchQuery",
        response_type: "ProjectSearchResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/tasks",
        request_type: "CreateTaskRequest",
        response_type: "TaskEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Delete,
        path: "/rpc/tasks/:id",
        request_type: "TaskId",
        response_type: "NoContent",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/tasks/:id/context-refs",
        request_type: "TaskId",
        response_type: "TaskContextRefsEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/tasks/:id/last-message",
        request_type: "TaskId",
        response_type: "TaskLastMessageResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/tasks/:id/pending-question",
        request_type: "TaskId",
        response_type: "TaskPendingQuestionResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/tasks/:id/referenced-by",
        request_type: "TaskId",
        response_type: "TaskContextRefsEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Patch,
        path: "/rpc/tasks/:id/status",
        request_type: "UpdateTaskStatusRequest",
        response_type: "TaskEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Patch,
        path: "/rpc/tasks/:id/title",
        request_type: "UpdateTaskTitleRequest",
        response_type: "TaskEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/tasks/reorder",
        request_type: "ReorderTasksRequest",
        response_type: "NoContent",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/tasks/:id/messages",
        request_type: "SendTaskMessageRequest",
        response_type: "StartedExecution",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/approvals",
        request_type: "()",
        response_type: "ApprovalsListResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/approvals",
        request_type: "CreateApprovalRequest",
        response_type: "ApprovalRequest",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/approvals/:id",
        request_type: "String",
        response_type: "ApprovalDetailResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/approvals/:id/respond",
        request_type: "ApprovalResponse",
        response_type: "ApprovalStatusResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/merges",
        request_type: "CreateMergeRequest",
        response_type: "MergeEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Patch,
        path: "/rpc/merges/:id/status",
        request_type: "UpdateMergeStatusRequest",
        response_type: "MergeEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/merges/:id/revert",
        request_type: "MergeId",
        response_type: "MergeEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/tasks/:task_id/merges",
        request_type: "TaskId",
        response_type: "MergeListResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/cli-status",
        request_type: "()",
        response_type: "CliStatusResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/developer/worktree-cleanup",
        request_type: "CleanupWorktreesRequest",
        response_type: "CleanupWorktreesResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/developer/worktree-info",
        request_type: "()",
        response_type: "WorktreeInfoResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/developer/worktree-sizes",
        request_type: "()",
        response_type: "WorktreeSizesResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/flags/registry",
        request_type: "()",
        response_type: "FlagRegistryResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/filesystem/cwd",
        request_type: "()",
        response_type: "CurrentDirectoryResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/filesystem/directory",
        request_type: "ListDirectoryQuery",
        response_type: "DirectoryListResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/filesystem/workspace-asset/:encoded_root/*relative_path",
        request_type: "WorkspaceAssetRequest",
        response_type: "WorkspaceAssetResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/filesystem/workspace-binary-file",
        request_type: "WorkspaceFileQuery",
        response_type: "WorkspaceBinaryFileResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/filesystem/workspace-entries",
        request_type: "WorkspaceEntriesQuery",
        response_type: "WorkspaceEntriesEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/filesystem/workspace-file",
        request_type: "WorkspaceFileQuery",
        response_type: "WorkspaceFileEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Delete,
        path: "/rpc/images/:id",
        request_type: "Uuid",
        response_type: "DeleteImageResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/images/:id/file",
        request_type: "Uuid",
        response_type: "ImageFileResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/images/metadata",
        request_type: "MetadataQuery",
        response_type: "ImageMetadataResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/images/upload",
        request_type: "ImageUploadMultipart",
        response_type: "ImageEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/skills",
        request_type: "ListSkillsQuery",
        response_type: "SkillsEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/projects/:project_id/cbase/persist",
        request_type: "PersistInput",
        response_type: "CbasePersistResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/projects/:project_id/cbase/query",
        request_type: "CbaseQueryRequest",
        response_type: "CbaseDocument",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/projects/:project_id/cbase/set-property",
        request_type: "SetPropertyRequest",
        response_type: "SetPropertyResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/projects/:project_id/git/status",
        request_type: "ProjectId",
        response_type: "GitStatusResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/projects/:project_id/git/decorated-tree",
        request_type: "ProjectId",
        response_type: "DecoratedTreeResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/projects/:project_id/git/branches",
        request_type: "ProjectId",
        response_type: "BranchListResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/projects/:project_id/git/branch",
        request_type: "ProjectId",
        response_type: "CurrentBranchResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/projects/:project_id/git/stage",
        request_type: "StageRequest",
        response_type: "GitStatusResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/projects/:project_id/git/unstage",
        request_type: "UnstageRequest",
        response_type: "GitStatusResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/projects/:project_id/git/commit",
        request_type: "CommitRequest",
        response_type: "CommitResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/projects/:project_id/git/diff",
        request_type: "DiffQuery",
        response_type: "WorkingDiffResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/projects/:project_id/git/push",
        request_type: "ProjectId",
        response_type: "GitStatusResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/projects/:project_id/git/pull",
        request_type: "ProjectId",
        response_type: "GitStatusResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/projects/:project_id/git/discard",
        request_type: "ProjectId",
        response_type: "GitStatusResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/projects/:project_id/git/discard-files",
        request_type: "DiscardFilesRequest",
        response_type: "GitStatusResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/projects/:project_id/git/init",
        request_type: "ProjectId",
        response_type: "CurrentBranchResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/task-runs/:id/git/status",
        request_type: "RunId",
        response_type: "GitStatusResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/task-runs/:id/git/decorated-tree",
        request_type: "RunId",
        response_type: "DecoratedTreeResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/task-runs/:id/git/branches",
        request_type: "RunId",
        response_type: "BranchListResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/task-runs/:id/git/branch",
        request_type: "RunId",
        response_type: "CurrentBranchResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/task-runs/:id/git/stage",
        request_type: "StageRequest",
        response_type: "GitStatusResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/task-runs/:id/git/unstage",
        request_type: "UnstageRequest",
        response_type: "GitStatusResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/task-runs/:id/git/commit",
        request_type: "CommitRequest",
        response_type: "CommitResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/task-runs/:id/git/diff",
        request_type: "DiffQuery",
        response_type: "WorkingDiffResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/task-runs/:id/git/push",
        request_type: "RunId",
        response_type: "GitStatusResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/task-runs/:id/git/pull",
        request_type: "RunId",
        response_type: "GitStatusResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/task-runs/:id/git/discard",
        request_type: "RunId",
        response_type: "GitStatusResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/task-runs/:id/git/discard-files",
        request_type: "DiscardFilesRequest",
        response_type: "GitStatusResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/executor/install-status",
        request_type: "()",
        response_type: "ExecutorInstallStatusResult",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/executor/mcp-status",
        request_type: "CheckMcpStatusQuery",
        response_type: "McpStatusResult",
    },
    TypedRouteBinding {
        method: HttpMethod::Delete,
        path: "/rpc/executor/pi/api-key",
        request_type: "PiProviderQuery",
        response_type: "PiCredentialMutationResult",
    },
    TypedRouteBinding {
        method: HttpMethod::Put,
        path: "/rpc/executor/pi/api-key",
        request_type: "SetPiApiKeyRequest",
        response_type: "PiCredentialMutationResult",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/executor/pi/credentials",
        request_type: "()",
        response_type: "Vec<PiCredentialInfo>",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/executor/pi/models",
        request_type: "()",
        response_type: "Vec<PiModelOption>",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/executor/profile",
        request_type: "()",
        response_type: "ExecutorProfileEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Put,
        path: "/rpc/executor/profile",
        request_type: "UpdateExecutorProfileRequest",
        response_type: "ExecutorProfileEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/mcp-config",
        request_type: "McpConfigQuery",
        response_type: "McpConfigResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Put,
        path: "/rpc/mcp-config",
        request_type: "SaveMcpConfigRequest",
        response_type: "McpConfigSaveResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/preferences",
        request_type: "()",
        response_type: "PreferencesEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Put,
        path: "/rpc/preferences",
        request_type: "UpdatePreferencesRequest",
        response_type: "PreferencesEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/preferences/appearance",
        request_type: "()",
        response_type: "AppearanceConfigEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Put,
        path: "/rpc/preferences/appearance",
        request_type: "UpdateAppearanceConfigRequest",
        response_type: "AppearanceConfigEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/preferences/editor",
        request_type: "()",
        response_type: "EditorConfigEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Put,
        path: "/rpc/preferences/editor",
        request_type: "UpdateEditorConfigRequest",
        response_type: "EditorConfigEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/preferences/merge",
        request_type: "()",
        response_type: "MergeSettingsEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Put,
        path: "/rpc/preferences/merge",
        request_type: "UpdateMergeSettingsRequest",
        response_type: "MergeSettingsEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/preferences/notifications",
        request_type: "()",
        response_type: "NotificationConfigEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Put,
        path: "/rpc/preferences/notifications",
        request_type: "UpdateNotificationConfigRequest",
        response_type: "NotificationConfigEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/ui-state",
        request_type: "()",
        response_type: "UiStateEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Put,
        path: "/rpc/ui-state",
        request_type: "UiStatePatch",
        response_type: "UiStateEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/executions/claude",
        request_type: "StartExecutionSessionRequest",
        response_type: "StartExecutionSessionResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/projects/:project_id/active-run",
        request_type: "ProjectId",
        response_type: "TaskRunWithTaskResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/task-runs",
        request_type: "CreateTaskRunRequest",
        response_type: "TaskRunEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/task-runs/:id/absolute-path",
        request_type: "TaskRunFileQuery",
        response_type: "TaskRunAbsolutePathResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/task-runs/:id/asset/*relative_path",
        request_type: "TaskRunAssetRequest",
        response_type: "TaskRunAssetResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/task-runs/:id/binary-file",
        request_type: "TaskRunFileQuery",
        response_type: "TaskRunBinaryFileResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/task-runs/:id/branch-status",
        request_type: "RunId",
        response_type: "BranchStatusResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/task-runs/:id/branches",
        request_type: "RunId",
        response_type: "TaskRunBranchListResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/task-runs/:id/cancel",
        request_type: "RunId",
        response_type: "CancelExecutionResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/task-runs/:id/conflicts/abort",
        request_type: "RunId",
        response_type: "AbortConflictsResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/task-runs/:id/diff",
        // Optional scope=session|branch; omission retains the branch stream,
        // for both the full-content and stats_only projections.
        request_type: "DiffStreamQuery",
        response_type: "TaskRunDiffStream",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/task-runs/:id/entries",
        request_type: "TaskRunEntriesQuery",
        response_type: "ProjectEntriesEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/task-runs/:id/executions",
        request_type: "StartExecutionProcessRequest",
        response_type: "ExecutionEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/task-runs/:id/file",
        request_type: "TaskRunFileQuery",
        response_type: "TaskRunFileEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/task-runs/:id/follow-up",
        request_type: "FollowUpRequest",
        response_type: "StartExecutionSessionResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/task-runs/:id/fork",
        request_type: "ForkRequest",
        response_type: "ForkResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Patch,
        path: "/rpc/task-runs/:id/git",
        request_type: "UpdateGitRequest",
        response_type: "TaskRunEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/task-runs/:id/images/upload",
        request_type: "TaskRunImageUploadMultipart",
        response_type: "ImageEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/task-runs/:id/logs",
        request_type: "RunId",
        response_type: "TaskRunLogsResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/task-runs/:id/logs",
        request_type: "AppendLogsRequest",
        response_type: "AppendLogsResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/task-runs/:id/media",
        request_type: "MediaQuery",
        response_type: "MediaEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/task-runs/:id/merge",
        request_type: "MergeTaskRunRequest",
        response_type: "MergeTaskRunResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/task-runs/:id/rebase",
        request_type: "RebaseTaskRunRequest",
        response_type: "RebaseTaskRunResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/task-runs/:id/reveal-in-finder",
        request_type: "TaskRunRevealRequest",
        response_type: "RevealTaskRunResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Patch,
        path: "/rpc/task-runs/:id/status",
        request_type: "UpdateStatusRequest",
        response_type: "ExecutionEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/task-runs/:id/with-task",
        request_type: "RunId",
        response_type: "TaskRunTaskProjectResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Patch,
        path: "/rpc/task-runs/:id/worktree-deleted",
        request_type: "RunId",
        response_type: "MarkWorktreeDeletedResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/task-runs/by-session/:session_id",
        request_type: "String",
        response_type: "TaskRunIdBySessionResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/tasks/:id/cancel",
        request_type: "TaskRunSelector",
        response_type: "CancelExecutionResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/tasks/:id/delegate",
        request_type: "DelegateRequest",
        response_type: "DelegateResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/tasks/:id/diff",
        request_type: "TaskRunSelector",
        response_type: "TaskDiffResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/tasks/:id/follow-up",
        request_type: "FollowUpRequest",
        response_type: "StartExecutionSessionResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/tasks/:id/fork",
        request_type: "ForkRequest",
        response_type: "ForkResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/tasks/:id/images",
        request_type: "TaskId",
        response_type: "ImageListResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/tasks/:id/images/upload",
        request_type: "TaskImageUploadMultipart",
        response_type: "ImageEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/tasks/:id/merge",
        request_type: "MergeTaskRunRequest",
        response_type: "MergeTaskRunResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/tasks/:id/rebase",
        request_type: "RebaseTaskRunRequest",
        response_type: "RebaseTaskRunResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/tasks/:id/runs",
        request_type: "TaskId",
        response_type: "TaskRunsResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/tasks/:id/transcript",
        request_type: "TaskId",
        response_type: "TaskTranscriptResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/events",
        request_type: "()",
        response_type: "AppEventStream",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/events/ui",
        request_type: "UiEventRequest",
        response_type: "TriggerUiEventResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/projects/:project_id/file-events",
        request_type: "ProjectId",
        response_type: "WorkspaceFileEventStream",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/rpc/projects/:project_id/sessions",
        request_type: "ProjectId",
        response_type: "SessionsResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Post,
        path: "/rpc/task-sessions",
        request_type: "CreateSessionRequest",
        response_type: "SessionEnvelope",
    },
    TypedRouteBinding {
        method: HttpMethod::Patch,
        path: "/rpc/task-sessions/:id/external",
        request_type: "UpdateExternalSessionRequest",
        response_type: "UpdateExternalSessionResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/sessions",
        request_type: "WorkspaceSessionsQuery",
        response_type: "SessionsResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/streams/browser",
        request_type: "BrowserQuery",
        response_type: "BrowserStream",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/streams/projects/:project_id/repo-events",
        request_type: "ProjectId",
        response_type: "RepoEventStream",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/streams/task-drafts",
        request_type: "StreamProjectQuery",
        response_type: "TaskDraftPatchStream",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/streams/task-runs/:id/repo-events",
        request_type: "RunId",
        response_type: "RepoEventStream",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/streams/tasks/:task_id/sessions",
        request_type: "TaskId",
        response_type: "TaskSessionPatchStream",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/tasks",
        request_type: "WorkspaceSessionsQuery",
        response_type: "TasksResponse",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/streams/tasks",
        request_type: "Option<ProjectId>",
        response_type: "PatchDocument<Task>",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/streams/tasks/:task_id/runs",
        request_type: "TaskId",
        response_type: "PatchDocument<Run>",
    },
    TypedRouteBinding {
        method: HttpMethod::Get,
        path: "/streams/task-runs/:id/logs",
        request_type: "RunId",
        response_type: "PatchDocument<LogEntry>",
    },
];

pub fn typed_binding(method: HttpMethod, path: &str) -> Option<&'static TypedRouteBinding> {
    TYPED_ROUTE_BINDINGS
        .iter()
        .find(|binding| binding.method == method && binding.path == path)
}

impl ContractCatalog {
    pub fn route(&self, method: HttpMethod, path: &str) -> Option<&RouteSpec> {
        self.routes
            .iter()
            .find(|route| route.method == method && route.path == path)
    }

    pub fn family<'a>(&'a self, parent_id: &'a str) -> impl Iterator<Item = &'a RouteSpec> + 'a {
        self.routes.iter().filter(move |route| {
            route
                .parent_ids
                .iter()
                .any(|candidate| candidate == parent_id)
        })
    }
}

impl RouteSpec {
    pub fn matches_concrete_path(&self, concrete_path: &str) -> bool {
        let concrete_path = concrete_path.split('?').next().unwrap_or(concrete_path);
        let template = self.path.split('/').filter(|part| !part.is_empty());
        let concrete = concrete_path.split('/').filter(|part| !part.is_empty());
        let template: Vec<_> = template.collect();
        let concrete: Vec<_> = concrete.collect();
        template.len() == concrete.len()
            && template.iter().zip(concrete).all(|(expected, actual)| {
                (expected.starts_with(':') || expected.starts_with('*')) && !actual.is_empty()
                    || *expected == actual
            })
    }

    pub fn support_level(&self) -> SupportLevel {
        if typed_binding(self.method, &self.path).is_some() {
            SupportLevel::Typed
        } else {
            SupportLevel::LosslessRaw
        }
    }
}

pub fn catalog() -> &'static ContractCatalog {
    static CATALOG: OnceLock<ContractCatalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let catalog: ContractCatalog =
            serde_json::from_str(INVENTORY_JSON).expect("embedded route inventory must be valid");
        assert_eq!(catalog.schema_version, 1, "contract catalog schema drift");
        assert_eq!(
            catalog.baseline_commit, SOURCE_COMMIT,
            "source baseline drift"
        );
        assert_eq!(
            catalog.contract_revision, CONTRACT_REV,
            "contract revision drift"
        );
        catalog
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_catalog_is_complete_and_pinned() {
        let catalog = catalog();
        assert_eq!(catalog.routes.len(), 160);
        assert_eq!(catalog.source_files.len(), 22);
        assert!(catalog
            .route(HttpMethod::Get, "/health")
            .is_some_and(|route| route.handler == "health"));
        assert_eq!(catalog.family("CT-08").count(), 12);
        assert_eq!(
            catalog
                .routes
                .iter()
                .filter(|route| route.support_level() == SupportLevel::Typed)
                .count(),
            160
        );
        for binding in TYPED_ROUTE_BINDINGS {
            assert!(
                catalog.route(binding.method, binding.path).is_some(),
                "typed binding missing from generated catalog: {} {}",
                binding.method.as_str(),
                binding.path
            );
        }
    }

    #[test]
    fn route_templates_validate_concrete_paths() {
        let route = catalog()
            .route(HttpMethod::Post, "/rpc/tasks/:id/messages")
            .unwrap();
        assert!(
            route.matches_concrete_path("/rpc/tasks/00000000-0000-0000-0000-000000000000/messages")
        );
        assert!(!route.matches_concrete_path("/rpc/projects/anything/messages"));
    }
}
