//! Bridge to the original backend server process.
//!
//! This crate owns everything about talking to the backend: resolving and
//! spawning the server binary, waiting for it to become healthy, typed HTTP
//! calls against its `/rpc/*` surface, and a thread-safe status handle the GUI
//! and the local API can read. Headless by design (no UI framework).
//!
//! Transport-independent models and reducers live in `backend-protocol`;
//! their existing module paths and root exports remain available here.
//!
//! Design doc: `docs/20260719_chro-orig-rust-port-plan.md` (P0).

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
pub mod status;
pub mod stream;
pub mod transport;
mod tree_events;
mod workspace_events;
pub use server_contract::{TreeEntryResponse, TreeResponse};
pub mod supervisor;
pub mod types;

pub use app_events::{subscribe_app_events, AppEventStreamEvent};
pub use client::{
    scoped_asset_file_url, scoped_binary_file_url, scoped_editor_asset_file_url,
    session_response_detail, workspace_asset_file_url, workspace_binary_file_url, BackendClient,
    GitScope, PathProbeScope, RawHttpBody, RawHttpResponse, WorkspaceScope, GIT_OPERATION_TIMEOUT,
    SIDECAR_READ_TIMEOUT,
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
pub use nav::{build_nav, relative_time, NavProject, NavTask};
pub use process::{LaunchSpec, ServerProcess};
pub use repo_events::{
    is_remote_tracking_ref, ref_names_branch, repo_event_matches, subscribe_repo_events,
    RepoEventFilter, RepoEventStreamEvent, WORKING_TREE_GIT_KINDS,
};
pub use server_contract::{
    AppTheme, AppearanceConfig, AppearanceConfigEnvelope, AppendLogsRequest, ApprovalActor,
    ApprovalDetailResponse, ApprovalPendingInfo, ApprovalRecord, ApprovalRequest, ApprovalResponse,
    ApprovalStatus, ApprovalStatusResponse, ApprovalsListResponse, BaseCodingAgent, BinaryBody,
    BranchInfo, BranchListResponse, BranchStatusResponse, BrowserInboundFrame,
    BrowserOutboundFrame, BrowserQuery, CbaseDataset, CbaseDefinition, CbaseDocument, CbaseFilter,
    CbaseFilterCondition, CbasePersistResponse, CbaseProperty, CbasePropertyType,
    CbaseQueryRequest, CbaseRow, CbaseSort, CbaseTableView, CbaseTemplate, CbaseView,
    CbaseViewResult, ChangedFileNode, CleanupWorktreesRequest, CleanupWorktreesResponse, CliStatus,
    CliStatusResponse, CommitResponse, CopyEntryRequest, CreateApprovalRequest,
    CreateDirectoryRequest, CreateMergeRequest, CreateTaskRunRequest, CurrentBranchResponse,
    DecoratedTreeResponse, DecorationStatus, Diff, DiffChangeKind, DiffQuery, EditorConfig,
    EditorConfigEnvelope, ExecutionEnvelope, ExecutorConfigs, ExecutorInstallInfo,
    ExecutorInstallStatusResult, ExecutorProfileEnvelope, ExecutorProfileId, FileChangeStatus,
    FilterOperator, FlagRegistryResponse, FlagView, ForkMode, ForkRequest, ForkResponse,
    ForkWorkspace, GitDecorations, GitStateKind, GitStatus, GitStatusResponse, ImageListResponse,
    LanguagePreference, LogEntry, McpConfigPayload, McpConfigResponse, McpConfigSaveResponse,
    McpStatusResult, MediaEnvelope, MediaItem, MediaQuery, MergeEnvelope, MergeId,
    MergeListResponse, MergeSettingsEnvelope, MergeStatus, MergeTaskRunRequest,
    MergeTaskRunResponse, MergeType, NotificationConfig, NotificationConfigEnvelope, PageState,
    PathProbe, PathProbeBatchResponse, PathProbeRequest, PersistInput, PiCredentialInfo,
    PiCredentialMutationResult, PiModelOption, PreferencesEnvelope, PreferencesPayload,
    QueueTaskMessageResponse, ReasoningEffort, RebaseTaskRunRequest, RebaseTaskRunResponse,
    RenameEntryRequest, ReorderEntry, ReorderTasksRequest, RepoEventFrame, RepoEventFrameType,
    RepoEventPayload, SaveMcpConfigRequest, ScreencastMetadata, SendQueuedMessageNowResponse,
    SessionQueueItem, SetPropertyRequest, SetPropertyResponse, SortDirection, SpeedMode,
    StartExecutionProcessRequest, StartExecutionSessionRequest, StartExecutionSessionResponse,
    TabInfo, TaskContextRef, TaskContextRefsEnvelope, TaskDiffResponse, TaskDraft,
    TaskDraftEventValue, TaskDraftId, TaskExchangeTurn, TaskExchangeTurnsResponse, TaskMerge,
    TaskRunAbsolutePathResponse, TaskRunBranchListResponse, TaskRunLogsResponse, TaskRunsResponse,
    TaskSession, TaskTranscriptResponse, UiEventKind, UiEventPayload, UiEventRequest,
    UpdateAppearanceConfigRequest, UpdateEditorConfigRequest, UpdateExecutorProfileRequest,
    UpdateGitRequest, UpdateMergeSettingsRequest, UpdateNotificationConfigRequest,
    UpdatePreferencesRequest, UpdateStatusRequest, WorkingDiffEntry, WorkingDiffResponse,
    WorktreeActivity, WorktreeEntryInfo, WorktreeInfoResponse, WorktreeSizesResponse,
    WriteBinaryFileMultipart, WriteBinaryFileResponse, WriteProjectFileRequest,
};
pub use server_contract::{ArchiveReason, SessionMergeState};
pub use status::{BackendHandle, BackendPhase, BackendStatusSnapshot};
pub use stream::{subscribe, StreamEvent};
pub use supervisor::{
    start, start_with_probe_observer, start_with_progress, BackendConfig, BackendStartupStage,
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
mod browser_stream;
pub use browser_stream::{subscribe_browser, BrowserStreamEvent, BrowserSubscription};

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
