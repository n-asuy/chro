//! Bridge to the original backend server process.
//!
//! Native server supervision and HTTP/WebSocket transport adapters.
//! Typed requests and feed protocols live in `backend-api`, shared with the
//! desktop and browser shell. This crate constructs that same client with a
//! Send-capable native HTTP adapter and owns the server status handle.
//!
//! Transport-independent models and reducers live in `backend-protocol`;
//! their existing module paths and root exports remain available here.
//!
//! Design doc: `docs/20260719_chro-orig-rust-port-plan.md` (P0).

pub use server_contract::{plugins, PluginTrigger, RuleMatch};
pub mod app_events;
pub mod auth;
pub mod client;
mod cloud;
pub use cloud::{CloudResolution, CloudResultChoice, CloudWaitingResult, ExecutionLocation};
pub mod conversation_model;
pub mod diff_stream;
pub mod document;
pub mod frame;
pub mod identity;
pub mod nav;
pub mod process;
pub mod repo_events;
pub mod resident;
pub use resident::{Attachment, BackendHealth, Endpoint};
pub mod status;
pub mod stream;
pub mod transport;
pub use server_contract::{TreeEntryResponse, TreeResponse};
pub mod supervisor;
pub mod traffic;
pub mod types;

pub use app_events::AppEventStreamEvent;
pub use client::{
    native_client, native_client_with_bearer, scoped_asset_file_url, scoped_binary_file_url,
    scoped_editor_asset_file_url, session_response_detail, workspace_asset_file_url,
    workspace_binary_file_url, BackendClient, GitScope, PathProbeScope, RawHttpBody,
    RawHttpResponse, WorkspaceScope, GIT_OPERATION_TIMEOUT, SIDECAR_READ_TIMEOUT,
};
pub use conversation_model::{
    display_entries_from_log_document, flatten_conversation_entries, group_conversation_entries,
    segment_conversation_entries, step_entry_summary, unloaded_historic_runs, ActionType,
    CommandExitStatus, CommandRunResult, ConversationGroup, ConversationSegment, DisplayEntry,
    DisplayEntryKind, FileChange, NormalizedEntry, NormalizedEntryError, NormalizedEntryType,
    RunConversationState, TodoItem, ToolResult, ToolResultValueType,
    ToolStatus as NormalizedToolStatus,
};
pub use diff_stream::run_diffs_from_document;
pub use document::PatchDocument;
pub use frame::StreamFrame;
pub use identity::{
    IdentityPolicy, ServerIdentityManifest, VerifiedServerIdentity, SERVER_IDENTITY_ENV,
};
pub use nav::relative_time;
pub use process::{BackendProfile, LaunchSpec, ServerProcess};
pub use repo_events::{
    is_remote_tracking_ref, ref_names_branch, repo_event_matches, RepoEventFilter,
    RepoEventStreamEvent, WORKING_TREE_GIT_KINDS,
};
pub use server_contract::{
    AppTheme, AppearanceConfig, AppearanceConfigEnvelope, ApprovalActor, ApprovalDetailResponse,
    ApprovalPendingInfo, ApprovalRecord, ApprovalRequest, ApprovalResponse, ApprovalStatus,
    ApprovalStatusResponse, ApprovalsListResponse, BaseCodingAgent, BinaryBody, BranchInfo,
    BranchListResponse, BranchStatusResponse, CbaseDataset, CbaseDefinition, CbaseDocument,
    CbaseFilter, CbaseFilterCondition, CbasePersistResponse, CbaseProperty, CbasePropertyType,
    CbaseQueryRequest, CbaseRow, CbaseSort, CbaseTableView, CbaseTemplate, CbaseView,
    CbaseViewResult, ChangedFileNode, CleanupWorktreesRequest, CleanupWorktreesResponse, CliStatus,
    CliStatusResponse, CommitResponse, CopyEntryRequest, CreateApprovalRequest,
    CreateDirectoryRequest, CurrentBranchResponse, DecoratedTreeResponse, DecorationStatus, Diff,
    DiffChangeKind, DiffQuery, EditorConfig, EditorConfigEnvelope, ExecutorConfigs,
    ExecutorInstallInfo, ExecutorInstallStatusResult, ExecutorProfileEnvelope, ExecutorProfileId,
    FileChangeStatus, FilterOperator, FlagRegistryResponse, FlagView, ForkMode, ForkRequest,
    ForkResponse, ForkWorkspace, GitDecorations, GitStateKind, GitStatus, GitStatusResponse,
    ImageListResponse, LanguagePreference, LogEntry, McpConfigPayload, McpConfigResponse,
    McpConfigSaveResponse, McpStatusResult, MediaEnvelope, MediaItem, MediaQuery, MergeId,
    MergeListResponse, MergeSettingsEnvelope, MergeStatus, MergeTaskRunRequest,
    MergeTaskRunResponse, MergeType, NotificationConfig, NotificationConfigEnvelope, PathProbe,
    PathProbeBatchResponse, PathProbeRequest, PersistInput, PiCredentialInfo,
    PiCredentialMutationResult, PiModelOption, PreferencesEnvelope, PreferencesPayload,
    QueueTaskMessageResponse, ReasoningEffort, RebaseTaskRunRequest, RebaseTaskRunResponse,
    RenameEntryRequest, ReorderEntry, ReorderTasksRequest, RepoEventFrame, RepoEventFrameType,
    RepoEventPayload, SaveMcpConfigRequest, SendQueuedMessageNowResponse, SessionQueueItem,
    SetPropertyRequest, SetPropertyResponse, SortDirection, SpeedMode,
    StartExecutionSessionRequest, StartExecutionSessionResponse, TaskContextRef,
    TaskContextRefsEnvelope, TaskDiffResponse, TaskDraft, TaskDraftEventValue, TaskDraftId,
    TaskExchangeTurn, TaskExchangeTurnsResponse, TaskMerge, TaskRunAbsolutePathResponse,
    TaskRunBranchListResponse, TaskRunsResponse, TaskSession, TaskTranscriptResponse, UiEventKind,
    UiEventPayload, UiEventRequest, UpdateAppearanceConfigRequest, UpdateEditorConfigRequest,
    UpdateExecutorProfileRequest, UpdateGitRequest, UpdateMergeSettingsRequest,
    UpdateNotificationConfigRequest, UpdatePreferencesRequest, WorkingDiffEntry,
    WorkingDiffResponse, WorktreeActivity, WorktreeEntryInfo, WorktreeInfoResponse,
    WorktreeSizesResponse, WriteBinaryFileMultipart, WriteBinaryFileResponse,
    WriteProjectFileRequest,
};
pub use server_contract::{ArchiveReason, SessionMergeState};
pub use status::{BackendHandle, BackendPhase, BackendStatusSnapshot};
pub use stream::StreamEvent;
pub use supervisor::{
    attach_or_spawn, start, start_with_probe_observer, start_with_progress, BackendConfig,
    BackendStartupStage,
};
pub use types::{
    latest_run, ContextRefRequest, CreateTaskRequest, ExecutionMode, HealthResponse, ImageEnvelope,
    ImageMetadataResponse, ImageResponse, ImageUploadMultipart, MetadataQuery, Project,
    ProjectEntriesEnvelope, ProjectEntriesQuery, ProjectEntry, ProjectFile, ProjectFileEnvelope,
    ProjectId, ProjectSearchQuery, ProjectSearchResponse, ProjectSearchResult, ProjectsEnvelope,
    Run, RunId, RunStatus, SendTaskMessageRequest, SkillSource, SkillSummary, SkillsEnvelope,
    StartedExecution, Task, TaskEnvelope, TaskId, TaskLastMessageResponse, TaskMessageMode,
    TaskPendingQuestionResponse, TaskRunEnvelope, TaskRunTaskProjectResponse, TaskRunsEnvelope,
    TaskStatus,
};

pub use server_contract::{
    AddRemoteHost, AgentLaunchSettingsEnvelope, AgentSignInFlow, AgentSignInFlowResponse,
    AgentSignInPrompt, AgentSignInStatus, AgentSignInStatusResponse, ArchivedWorktreeReport,
    ArchivedWorktreeUsage, ArchivedWorktreesEnvelope, CloudDiffResponse, CloudScreenResponse,
    CloudSnapshotResponse, CloudStartRequest, CloudStartResponse, CloudStatus, KeptWorktree,
    MobileAddressPreference, MobileAdvertisedAddress, MobileDevice, MobileDevicesResponse,
    MobileInterfacesResponse, PairingOfferRequest, PairingOfferResponse, QuestionToolEnvelope,
    RemoteHost, RemoteHostCheck, RemoteHostId, RemoteHostProtocol, RemoteHostStatus,
    RemoteTurnConnection, SessionDeletePlan, SessionListItem, SessionListQuery,
    SessionLocationResponse, SessionPage, SetTaskIconRequest, UiStateEnvelope, UiStatePatch,
    UpdateAgentLaunchSettingsRequest, UpdateArchivedWorktreeLimitRequest,
    UpdateMergeAutoArchiveRequest, UpdateQuestionToolRequest, UpdateRemoteHost,
};

pub use server_contract::SessionListWindowQuery;
pub use server_contract::{
    Automation, AutomationDetail, AutomationId, AutomationList, AutomationNotify,
    AutomationOutcome, AutomationRun, AutomationRunId, AutomationSchedule, AutomationTrigger,
    CreateAutomationRequest, UpdateAutomationRequest,
};
