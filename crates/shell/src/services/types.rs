use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use backend_protocol::{
    AppearanceConfig, BranchListResponse, CbaseDocument, CbasePersistResponse, CbaseQueryRequest,
    CliStatusResponse, ContextRefRequest, DisplayEntry, EditorConfig, ExecutorInstallStatusResult,
    ExecutorProfileEnvelope, ExecutorProfileId, ImageResponse, ImageUploadMultipart,
    NotificationConfig, PathProbeScope, PersistInput, PiModelOption, PreferencesPayload, ProjectId,
    RunId, Task, TaskId, TaskLastMessageResponse, WorkspaceScope,
};
use serde_json::Value;
use uuid::Uuid;

use crate::files_state::{
    FileDocumentState, FileResourceKey, ProjectSearchState, SearchSort, WorkspaceTreeState,
};
use crate::review_state::{RepositoryReviewState, ReviewOperation};
use crate::search_suggestions::FolderSuggestions;

use super::MapDelta;

/// What a window shows, published for the desktop's local operator API.
#[derive(Clone, Debug, Default)]
pub struct ApiSnapshot {
    pub focused_pane_id: Option<::workspace::PaneId>,
    pub panes: Vec<ApiSnapshotPane>,
    pub git: ::workspace::GitRuntime,
    /// Each provider and whether its tool is available.
    pub providers: Vec<(String, bool)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ApiSnapshotPane {
    pub id: ::workspace::PaneId,
    pub active_tab_id: Option<::workspace::TabId>,
    pub tabs: Vec<ApiSnapshotTab>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ApiSnapshotTab {
    pub id: ::workspace::TabId,
    pub title: String,
    pub kind: ::workspace::TabKind,
}

/// A mutation requested over the operator API, applied by the shell on its
/// own thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiCommand {
    SetTabTitle {
        tab: Uuid,
        title: String,
    },
    /// Open a link target, then show a right-dock panel when one is named.
    /// The outcome is reported under `ticket`.
    Open {
        ticket: u64,
        target: crate::deep_link::DeepLinkTarget,
        panel: Option<::workspace::RightDockPanel>,
    },
    /// Run a window action as its menu item or shortcut would.
    Action {
        ticket: u64,
        action: crate::workspace_actions::ViewAction,
    },
}

/// What the server said about sessions a window's tabs show but its live
/// session list lacks: which of them exist, archived.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionCheck {
    pub asked: Vec<backend_protocol::TaskId>,
    /// `Err` when the server could not be asked; nothing is concluded then.
    pub archived: Result<HashSet<backend_protocol::TaskId>, String>,
}

/// Why a view command did not apply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandError {
    /// What it names does not exist here, or could not be found in time.
    NotFound(String),
    /// It could not run in this window.
    Failed(String),
}

/// What became of a view command: applied, with the window state published,
/// or refused with the reason.
pub type CommandOutcome = Result<(), CommandError>;

#[derive(Clone)]
pub struct UiFeedSnapshot {
    pub revision: u64,
    pub api_commands: Vec<ApiCommand>,
    /// Startup observations captured with this feed's data, rather than read
    /// from a background publisher while an older feed is being rendered.
    pub startup_metadata_received: bool,
    /// The backend's phase, when it changed.
    pub backend_phase: Option<BackendState>,
    pub ui_events: Vec<backend_protocol::UiEventPayload>,
    /// The session data that changed since the previous feed.
    pub session: SessionFeedDelta,
    pub task_stream_epoch: u64,
    pub session_checks: Vec<SessionCheck>,
    pub conversation_entries: HashMap<TaskId, Arc<Vec<DisplayEntry>>>,
    pub conversation_streams: MapDelta<TaskId, ConversationStreamState>,
    /// Tasks released since the previous feed; their transcripts go too.
    pub forgotten_tasks: Vec<TaskId>,
    pub project_open_results: Vec<ProjectOpenResult>,
    pub general_chat_results: Vec<Result<backend_protocol::Project, String>>,
    pub task_promotions: Vec<TaskPromotion>,
    pub prompt_dispatch_results: Vec<PromptDispatchResult>,
    pub approval_response_results: Vec<ApprovalResponseResult>,
    pub session_queue_results: Vec<SessionQueueCommandResult>,
    pub task_title_results: Vec<TaskTitleResult>,
    pub task_fork_results: Vec<TaskForkResult>,
    pub composer_suggestion_results: Vec<ComposerSuggestionResult>,
    pub skills_panel_results: Vec<SkillsPanelResult>,
    pub gallery_results: Vec<GalleryResult>,
    pub gallery_video_thumbnail_results: Vec<GalleryVideoThumbnailResult>,
    pub mobile_results: Vec<crate::mobile_pairing::MobileResult>,
    pub mcp_config_results: Vec<McpConfigResult>,
    pub mcp_save_results: Vec<McpSaveResult>,
    pub mcp_status_results: Vec<McpStatusResult>,
    pub pi_credentials_results: Vec<PiCredentialsResult>,
    pub pi_credential_mutation_results: Vec<PiCredentialMutationResult>,
    pub merge_settings_results: Vec<MergeSettingsResult>,
    pub merge_settings_save_results: Vec<MergeSettingsSaveResult>,
    pub worktree_diagnostics_results: Vec<WorktreeDiagnosticsResult>,
    pub worktree_cleanup_results: Vec<WorktreeCleanupResult>,
    pub feature_flags_results: Vec<FeatureFlagsResult>,
    pub project_branches_results: Vec<ProjectBranchesResult>,
    pub image_upload_results: Vec<ImageUploadResult>,
    pub image_metadata: MapDelta<String, ImageMetadataState>,
    /// The workspace data that changed since the previous feed.
    pub workspace: WorkspaceFeedDelta,
    pub review_action_results: Vec<ReviewActionResult>,
    /// The agent states that changed since the previous feed.
    pub agents: AgentFeedDelta,
    pub launch_results: Vec<crate::agent_launch_settings::LaunchResult>,
    /// The settings states that changed since the previous feed.
    pub settings: SettingsFeedDelta,
    pub file_documents: HashMap<FileResourceKey, FileDocumentState>,
    pub cbase_query_results: Vec<CbaseQueryResult>,
    pub cbase_persist_results: Vec<CbasePersistResult>,
    pub cbase_property_mutation_results: Vec<CbasePropertyMutationResult>,
    pub cbase_invalidations: Vec<CbaseInvalidation>,
    pub open_document_invalidations: Vec<OpenDocumentInvalidation>,
    pub editor_link_search_results: Vec<EditorLinkSearchResult>,
    pub workspace_file_operation_results: Vec<WorkspaceFileOperationResult>,
    pub document_write_results: Vec<super::DocumentWriteResult>,
    /// The UI-state keys that changed: every key the first time the
    /// document is loaded, `None` while it is not or nothing changed.
    pub ui_state: Option<MapDelta<String, Value>>,
}

/// The session data that changed since the window's previous feed. Lists
/// come whole when they changed; keyed maps carry only their changed entries.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionFeedDelta {
    /// A relative-time label the session lists show ("5m") crossed a
    /// boundary, so the lists read differently without any data changing.
    pub relative_times: bool,
    pub projects: Option<Vec<backend_protocol::Project>>,
    pub tasks: Option<Vec<Task>>,
    pub path_probes: MapDelta<(PathProbeScope, String), Option<backend_protocol::PathProbe>>,
    pub task_runs: MapDelta<TaskId, TaskRunsState>,
    pub streaming_run_ids: MapDelta<TaskId, RunId>,
    pub approvals: MapDelta<TaskId, Vec<backend_protocol::ApprovalRecord>>,
    pub task_previews: MapDelta<TaskId, TaskPreview>,
    pub task_session_previews: MapDelta<(TaskId, Uuid), TaskSessionPreviewState>,
    pub task_context_refs: MapDelta<TaskId, Vec<backend_protocol::TaskContextRef>>,
    pub task_references: MapDelta<TaskId, TaskReferencesState>,
    pub task_last_messages: MapDelta<TaskId, TaskLastMessageResponse>,
    /// What each task last ran with, from its newest run.
    pub task_executor_profiles: MapDelta<TaskId, ExecutorProfileId>,
}

impl SessionFeedDelta {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// The settings whose load or save state changed since the window's
/// previous feed, each as it is now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SettingsFeedDelta {
    pub appearance_config: Option<AppearanceConfigState>,
    pub editor_config: Option<EditorConfigState>,
    pub preferences: Option<PreferencesState>,
    pub notification_config: Option<NotificationConfigState>,
}

/// The agent states that changed since the window's previous feed, each as
/// it is now: the executor catalog, the default-profile save, the agent CLI
/// status and the agent install status.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentFeedDelta {
    pub executor_catalog: Option<ExecutorCatalogState>,
    pub executor_profile_update: Option<ExecutorProfileUpdateState>,
    pub cli_status: Option<CliStatusState>,
    pub executor_install_status: Option<ExecutorInstallStatusState>,
}

/// The workspace data that changed since the window's previous feed: the
/// file trees and repositories whose state changed, and the changed entries
/// of the project searches, folder suggestions and file operation progress.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkspaceFeedDelta {
    /// The file trees that changed, whole; the services never drop a tree.
    pub trees: HashMap<WorkspaceScope, WorkspaceTreeState>,
    pub reviews: HashMap<backend_protocol::GitScope, Arc<RepositoryReviewState>>,
    pub project_searches: MapDelta<ProjectId, ProjectSearchState>,
    pub project_folder_suggestions: MapDelta<ProjectId, FolderSuggestions>,
    pub file_operation_progress: MapDelta<Uuid, WorkspaceFileOperationProgress>,
}

impl WorkspaceFeedDelta {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConversationStreamState {
    Loading,
    Ready,
    HistoryLoadFailed,
    Reconnecting(String),
    Error(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum TaskDraftsState {
    Loading,
    Ready(Vec<backend_protocol::TaskDraft>),
    Disconnected {
        last_good: Vec<backend_protocol::TaskDraft>,
        error: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskReferenceLists {
    pub outgoing: Vec<backend_protocol::TaskContextRef>,
    pub incoming: Vec<backend_protocol::TaskContextRef>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskReferencesState {
    Loading(Option<TaskReferenceLists>),
    Ready(TaskReferenceLists),
    Failed {
        last_good: Option<TaskReferenceLists>,
        error: String,
    },
}

impl TaskReferencesState {
    pub fn current(&self) -> Option<&TaskReferenceLists> {
        match self {
            Self::Loading(last_good) => last_good.as_ref(),
            Self::Ready(ready) => Some(ready),
            Self::Failed { last_good, .. } => last_good.as_ref(),
        }
    }

    pub(super) fn last_good(&self) -> Option<TaskReferenceLists> {
        self.current().cloned()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliStatusState {
    NotLoaded,
    Loading(Option<CliStatusResponse>),
    Ready(CliStatusResponse),
    Failed {
        last_good: Option<CliStatusResponse>,
        error: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecutorInstallStatusState {
    NotLoaded,
    Loading(Option<ExecutorInstallStatusResult>),
    Ready(ExecutorInstallStatusResult),
    Failed {
        last_good: Option<ExecutorInstallStatusResult>,
        error: String,
    },
}

impl ExecutorInstallStatusState {
    pub fn status(&self) -> Option<&ExecutorInstallStatusResult> {
        match self {
            Self::Loading(last_good) => last_good.as_ref(),
            Self::Ready(status) => Some(status),
            Self::Failed { last_good, .. } => last_good.as_ref(),
            Self::NotLoaded => None,
        }
    }

    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Failed { error, .. } => Some(error),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum EditorConfigState {
    NotLoaded,
    Loading(Option<EditorConfig>),
    Ready(EditorConfig),
    Failed {
        last_good: Option<EditorConfig>,
        error: String,
        saving: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppearanceConfigState {
    NotLoaded,
    Loading(Option<AppearanceConfig>),
    Ready(AppearanceConfig),
    Failed {
        last_good: Option<AppearanceConfig>,
        error: String,
    },
}

impl AppearanceConfigState {
    pub fn current(&self) -> Option<&AppearanceConfig> {
        match self {
            Self::Loading(Some(config)) | Self::Ready(config) => Some(config),
            Self::Failed {
                last_good: Some(config),
                ..
            } => Some(config),
            Self::NotLoaded
            | Self::Loading(None)
            | Self::Failed {
                last_good: None, ..
            } => None,
        }
    }
}

impl EditorConfigState {
    pub fn current(&self) -> Option<&EditorConfig> {
        match self {
            Self::Loading(Some(config)) | Self::Ready(config) => Some(config),
            Self::Failed {
                last_good: Some(config),
                ..
            } => Some(config),
            Self::NotLoaded
            | Self::Loading(None)
            | Self::Failed {
                last_good: None, ..
            } => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreferencesState {
    NotLoaded,
    Loading(Option<PreferencesPayload>),
    Ready(PreferencesPayload),
    Failed {
        last_good: Option<PreferencesPayload>,
        error: String,
        saving: bool,
    },
}

impl PreferencesState {
    pub fn current(&self) -> Option<&PreferencesPayload> {
        match self {
            Self::Loading(Some(preferences)) | Self::Ready(preferences) => Some(preferences),
            Self::Failed {
                last_good: Some(preferences),
                ..
            } => Some(preferences),
            Self::NotLoaded
            | Self::Loading(None)
            | Self::Failed {
                last_good: None, ..
            } => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotificationConfigState {
    NotLoaded,
    Loading(Option<NotificationConfig>),
    Ready(NotificationConfig),
    Failed {
        last_good: Option<NotificationConfig>,
        error: String,
    },
}

impl NotificationConfigState {
    pub fn current(&self) -> Option<&NotificationConfig> {
        match self {
            Self::Loading(Some(config)) | Self::Ready(config) => Some(config),
            Self::Failed {
                last_good: Some(config),
                ..
            } => Some(config),
            Self::NotLoaded
            | Self::Loading(None)
            | Self::Failed {
                last_good: None, ..
            } => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceTreeRequest {
    pub scope: WorkspaceScope,
    pub relative_path: Option<String>,
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDocumentRequest {
    pub resource: FileResourceKey,
    pub generation: u64,
    /// Follows a change on disk behind an open document: a failed read keeps
    /// what is on screen instead of replacing it with an error.
    pub refresh: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CbaseQueryLoadRequest {
    pub resource: FileResourceKey,
    pub project_id: ProjectId,
    pub request: CbaseQueryRequest,
    pub generation: u64,
    pub append: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CbaseQueryResult {
    pub request: CbaseQueryLoadRequest,
    pub result: Result<CbaseDocument, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CbasePersistLoadRequest {
    pub resource: FileResourceKey,
    pub project_id: ProjectId,
    pub request: PersistInput,
    pub source_revision: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CbasePersistResult {
    pub request: CbasePersistLoadRequest,
    pub result: Result<CbasePersistResponse, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CbasePropertyMutationRequest {
    pub id: Uuid,
    pub resource: FileResourceKey,
    pub project_id: ProjectId,
    pub file_path: String,
    pub key: String,
    pub value: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CbasePropertyMutationResult {
    pub request: CbasePropertyMutationRequest,
    pub result: Result<(), String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenDocumentInvalidation {
    pub scope: WorkspaceScope,
    /// `None` means resync/reconnect and therefore invalidates every document.
    pub paths: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CbaseInvalidation {
    pub project_id: ProjectId,
    /// `None` means resync/reconnect and therefore invalidates every dataset.
    pub paths: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSearchRequest {
    pub project_id: ProjectId,
    pub query: String,
    pub match_case: bool,
    pub sort: SearchSort,
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderSuggestionRequest {
    pub project_id: ProjectId,
    pub partial: String,
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorLinkSearchRequest {
    pub id: Uuid,
    pub resource: FileResourceKey,
    pub link_path: String,
    pub query: String,
    pub create_on_miss: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorLinkSearchResult {
    pub request: EditorLinkSearchRequest,
    pub result: Result<server_contract::ResolveFileResponse, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceFileOperation {
    CreateFile {
        project_id: ProjectId,
        relative_path: String,
        content: String,
    },
    WriteBinaryFile {
        project_id: ProjectId,
        relative_path: String,
        bytes: Vec<u8>,
    },
    CreateDirectory {
        project_id: ProjectId,
        relative_path: String,
    },
    Rename {
        project_id: ProjectId,
        old_relative_path: String,
        new_relative_path: String,
    },
    Copy {
        project_id: ProjectId,
        source_relative_path: String,
        dest_relative_path: String,
    },
    Delete {
        project_id: ProjectId,
        relative_path: String,
    },
    ImportExternalFiles {
        project_id: ProjectId,
        files: Vec<ExternalImportFile>,
    },
    Reveal {
        scope: WorkspaceScope,
        relative_path: String,
    },
    ResolveRunAbsolutePath {
        run_id: RunId,
        relative_path: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalImportFile {
    /// The dropped file or folder, as the host granted it.
    pub file: ui_core::host::FileEntry,
    pub dest_relative_path: String,
}

impl WorkspaceFileOperation {
    pub fn scope(&self) -> WorkspaceScope {
        match self {
            Self::CreateFile { project_id, .. }
            | Self::WriteBinaryFile { project_id, .. }
            | Self::CreateDirectory { project_id, .. }
            | Self::Rename { project_id, .. }
            | Self::Copy { project_id, .. }
            | Self::Delete { project_id, .. }
            | Self::ImportExternalFiles { project_id, .. } => WorkspaceScope::Project(*project_id),
            Self::Reveal { scope, .. } => *scope,
            Self::ResolveRunAbsolutePath { run_id, .. } => WorkspaceScope::Run(*run_id),
        }
    }

    pub fn success_label(&self) -> &'static str {
        match self {
            Self::CreateFile { .. } => "File created",
            Self::WriteBinaryFile { .. } => "Binary file saved",
            Self::CreateDirectory { .. } => "Folder created",
            Self::Rename { .. } => "Renamed",
            Self::Copy { .. } => "Duplicated",
            Self::Delete { .. } => "Deleted",
            Self::ImportExternalFiles { .. } => "Files imported",
            Self::Reveal { .. } => "Revealed in Finder",
            Self::ResolveRunAbsolutePath { .. } => "Absolute path copied",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceFileOperationRequest {
    pub id: Uuid,
    pub operation: WorkspaceFileOperation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceFileOperationResult {
    pub request: WorkspaceFileOperationRequest,
    pub result: Result<Option<String>, String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceFileOperationProgress {
    pub completed: usize,
    pub total: usize,
    pub current: Option<String>,
}

impl CliStatusState {
    /// The local desktop API uses the server's detection, including unknown
    /// agent names reported by a newer server and the last successful result.
    pub fn providers(&self) -> Vec<(String, bool)> {
        self.status().map_or_else(Vec::new, |status| {
            status
                .agents
                .iter()
                .map(|agent| {
                    let label = backend_protocol::BaseCodingAgent::from_cli_name(&agent.name)
                        .map_or_else(|| agent.name.clone(), |kind| kind.label().to_owned());
                    (label, agent.found)
                })
                .collect()
        })
    }

    pub fn status(&self) -> Option<&CliStatusResponse> {
        match self {
            Self::Loading(Some(status)) | Self::Ready(status) => Some(status),
            Self::Failed {
                last_good: Some(status),
                ..
            } => Some(status),
            Self::NotLoaded
            | Self::Loading(None)
            | Self::Failed {
                last_good: None, ..
            } => None,
        }
    }

    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading(_))
    }

    pub fn needs_initial_load(&self) -> bool {
        matches!(
            self,
            Self::NotLoaded
                | Self::Failed {
                    last_good: None,
                    ..
                }
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ExecutorCatalogState {
    Loading,
    Ready {
        envelope: ExecutorProfileEnvelope,
        pi_models: Vec<PiModelOption>,
        agent_models: Vec<server_contract::model_catalog::AgentModelOption>,
    },
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ExecutorProfileUpdateState {
    #[default]
    Idle,
    Saving,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageMetadataState {
    Loading,
    Ready(backend_protocol::ImageMetadataResponse),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TaskPreviewKey {
    pub task_id: TaskId,
    pub updated_at: String,
    pub awaiting_input: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskPreviewContent {
    pub exchange: TaskLastMessageResponse,
    pub turns: Vec<backend_protocol::TaskExchangeTurn>,
    pub pending_question: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskPreviewState {
    Loading,
    Ready(TaskPreviewContent),
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskPreview {
    pub updated_at: String,
    pub awaiting_input: bool,
    pub state: TaskPreviewState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskSessionPreviewState {
    Loading,
    Ready(TaskLastMessageResponse),
    Failed,
}

#[derive(Clone, Debug)]
pub struct ProjectOpenResult {
    pub path: String,
    pub result: Result<backend_protocol::Project, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TaskPromotion {
    pub origin_tab: Uuid,
    pub task: backend_protocol::Task,
}

/// A session's runs as its windowed run stream and turn pages delivered
/// them: the newest runs down to a floor, plus runs read on their own (see
/// [`backend_protocol::RunWindow`]). A long session has thousands of runs;
/// the window holds the ones the reader reached. Cloning shares the rows,
/// since the feed carries the whole state of each session it changed.
#[derive(Clone, Debug, PartialEq)]
pub struct TaskRunsState {
    pub loading: bool,
    pub window: backend_protocol::RunWindow<backend_protocol::Run>,
}

/// A page of turns asked for past a session's run window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnPageState {
    /// Waiting for the services loop.
    Requested,
    /// Being read.
    Loading,
}

impl TaskRunsState {
    /// Every held run, newest first.
    pub fn runs(&self) -> &[backend_protocol::Run] {
        self.window.rows()
    }
}

impl Default for TaskRunsState {
    fn default() -> Self {
        Self {
            loading: true,
            window: Default::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptDispatchStatus {
    Accepted {
        task_id: TaskId,
        run_id: RunId,
    },
    Failed(String),
    Cancelled {
        task_id: Option<TaskId>,
        run_id: Option<RunId>,
    },
    CancelFailed {
        task_id: Option<TaskId>,
        run_id: Option<RunId>,
        error: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptDispatchResult {
    pub origin_tab: Uuid,
    pub status: PromptDispatchStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptCancelRequest {
    pub origin_tab: Uuid,
    pub task_id: Option<TaskId>,
    pub run_id: Option<RunId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingApprovalResponse {
    pub tab_id: Uuid,
    pub task_id: TaskId,
    pub approval_id: String,
    pub response: backend_protocol::ApprovalResponse,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalResponseResult {
    pub tab_id: Uuid,
    pub task_id: TaskId,
    pub approval_id: String,
    pub result: Result<backend_protocol::ApprovalStatus, String>,
}

/// A change a person makes to a session's queue on the server.
#[derive(Clone, Debug, PartialEq)]
pub enum SessionQueueAction {
    /// A message the composer wrote while a turn ran.
    Queue(Box<QueuedPrompt>),
    Edit {
        item_id: Uuid,
        prompt: String,
    },
    Reorder {
        item_ids: Vec<Uuid>,
    },
    SendNow {
        item_id: Uuid,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionQueueCommand {
    pub id: Uuid,
    pub task_id: TaskId,
    pub action: SessionQueueAction,
}

/// How a [`SessionQueueCommand`] ended. Success carries nothing: the queue
/// stream shows the result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionQueueCommandResult {
    pub id: Uuid,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QueuedPrompt {
    pub origin_tab: Option<Uuid>,
    pub task_id: Option<TaskId>,
    pub create_task_id: Option<TaskId>,
    pub project_id: Option<ProjectId>,
    pub project_path: Option<String>,
    pub title: String,
    pub prompt: String,
    pub context_refs: Vec<ContextRefRequest>,
    pub selected_skill_ids: Vec<String>,
    pub image_ids: Option<Vec<Uuid>>,
    /// Captured at submit time. A task with no selected run starts a new
    /// attempt; an existing run and explicit retry continue with `auto`.
    pub mode: backend_protocol::TaskMessageMode,
    pub executor_profile_id: Option<ExecutorProfileId>,
    pub use_worktree: Option<bool>,
    pub target_branch: Option<String>,
    pub execution_location: Option<crate::cloud_sessions::ExecutionLocation>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct RunPromptRequest {
    pub(super) prompt: String,
    pub(super) context_refs: Vec<ContextRefRequest>,
    pub(super) selected_skill_ids: Vec<String>,
    pub(super) image_ids: Option<Vec<Uuid>>,
    pub(super) mode: backend_protocol::TaskMessageMode,
    pub(super) executor_profile_id: Option<ExecutorProfileId>,
    pub(super) use_worktree: Option<bool>,
    pub(super) target_branch: Option<String>,
    pub(super) execution_location: Option<crate::cloud_sessions::ExecutionLocation>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingTaskStatusChange {
    pub task_id: TaskId,
    pub status: backend_protocol::TaskStatus,
    pub cancel_active_first: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TaskTitleResult {
    pub task_id: TaskId,
    pub requested_title: String,
    pub result: Result<Task, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingTaskFork {
    pub source_task_id: TaskId,
    pub source_run_id: Option<RunId>,
    pub workspace: Option<backend_protocol::ForkWorkspace>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TaskForkResult {
    pub source_task_id: TaskId,
    pub result: Result<backend_protocol::ForkResponse, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposerSuggestionKind {
    At,
    Skill,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposerSuggestionRequest {
    pub tab_id: Uuid,
    pub generation: u64,
    pub kind: ComposerSuggestionKind,
    pub query: String,
    pub project_id: Option<ProjectId>,
    pub workspace_path: Option<String>,
    pub load_skills: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposerSuggestionContent {
    pub error: Option<String>,
    pub skills: Option<Vec<backend_protocol::SkillSummary>>,
    pub files: Vec<backend_protocol::ProjectSearchResult>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposerSuggestionResult {
    pub tab_id: Uuid,
    pub generation: u64,
    pub kind: ComposerSuggestionKind,
    pub result: Result<ComposerSuggestionContent, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillsPanelRequest {
    pub generation: u64,
    pub workspace_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillsPanelResult {
    pub generation: u64,
    pub workspace_path: Option<String>,
    pub result: Result<Vec<backend_protocol::SkillSummary>, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GalleryResult {
    pub scope: WorkspaceScope,
    pub generation: u64,
    pub result: Result<backend_protocol::MediaEnvelope, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GalleryVideoThumbnailResult {
    pub scope: WorkspaceScope,
    pub relative_path: String,
    pub result: Result<Vec<u8>, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpConfigRequest {
    pub generation: u64,
    pub executor: backend_protocol::BaseCodingAgent,
}

#[derive(Clone, Debug, PartialEq)]
pub struct McpConfigResult {
    pub generation: u64,
    pub executor: backend_protocol::BaseCodingAgent,
    pub result: Result<backend_protocol::McpConfigResponse, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct McpSaveRequest {
    pub generation: u64,
    pub executor: backend_protocol::BaseCodingAgent,
    pub servers: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct McpSaveResult {
    pub generation: u64,
    pub executor: backend_protocol::BaseCodingAgent,
    pub result: Result<backend_protocol::McpConfigSaveResponse, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpStatusRequest {
    pub generation: u64,
    pub executor: backend_protocol::BaseCodingAgent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpStatusResult {
    pub generation: u64,
    pub executor: backend_protocol::BaseCodingAgent,
    pub result: Result<backend_protocol::McpStatusResult, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PiCredentialsRequest {
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PiCredentialsResult {
    pub generation: u64,
    pub result: Result<Vec<backend_protocol::PiCredentialInfo>, String>,
}

#[derive(Clone, PartialEq, Eq)]
pub enum PiCredentialMutationRequest {
    Set {
        generation: u64,
        provider: String,
        key: String,
    },
    Delete {
        generation: u64,
        provider: String,
    },
}

impl std::fmt::Debug for PiCredentialMutationRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Set {
                generation,
                provider,
                ..
            } => formatter
                .debug_struct("Set")
                .field("generation", generation)
                .field("provider", provider)
                .field("key", &"<redacted>")
                .finish(),
            Self::Delete {
                generation,
                provider,
            } => formatter
                .debug_struct("Delete")
                .field("generation", generation)
                .field("provider", provider)
                .finish(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PiCredentialMutationKind {
    Set,
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PiCredentialMutationResult {
    pub generation: u64,
    pub provider: String,
    pub kind: PiCredentialMutationKind,
    pub result: Result<backend_protocol::PiCredentialMutationResult, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeSettingsRequest {
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeSettingsResult {
    pub generation: u64,
    pub result: Result<backend_protocol::MergeSettingsEnvelope, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeSettingsSaveRequest {
    pub generation: u64,
    pub merge_commit_template: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeSettingsSaveResult {
    pub generation: u64,
    pub result: Result<backend_protocol::MergeSettingsEnvelope, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeDiagnosticsRequest {
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeDiagnosticsPayload {
    pub info: backend_protocol::WorktreeInfoResponse,
    pub sizes: WorktreeSizesState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorktreeSizesState {
    Loading,
    Ready(backend_protocol::WorktreeSizesResponse),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeDiagnosticsResult {
    pub generation: u64,
    pub result: Result<WorktreeDiagnosticsPayload, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeCleanupRequest {
    pub generation: u64,
    pub paths: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeCleanupResult {
    pub generation: u64,
    pub result: Result<backend_protocol::CleanupWorktreesResponse, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeatureFlagsRequest {
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeatureFlagsResult {
    pub generation: u64,
    pub result: Result<backend_protocol::FlagRegistryResponse, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectBranchesRequest {
    pub initialize_git: bool,
    pub tab_id: Uuid,
    pub generation: u64,
    pub project_id: Option<ProjectId>,
    pub workspace_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectBranchesResult {
    pub tab_id: Uuid,
    pub generation: u64,
    pub project_id: Option<ProjectId>,
    pub result: Result<BranchListResponse, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageUploadTarget {
    Global,
    #[allow(dead_code)] // Supported by the original hook; this screen selects global or run.
    Task(TaskId),
    Run(RunId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingImageUpload {
    pub tab_id: Uuid,
    pub client_id: Uuid,
    pub target: ImageUploadTarget,
    pub upload: ImageUploadMultipart,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageUploadResult {
    pub tab_id: Uuid,
    pub client_id: Uuid,
    pub result: Result<ImageResponse, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewAction {
    Stage(Vec<String>),
    Unstage(Vec<String>),
    Commit(String),
    Push,
    Pull,
    DiscardAll,
    DiscardFiles(Vec<String>),
    MergeRun {
        commit_message: Option<String>,
    },
    RebaseRun {
        new_base_branch: String,
        old_base_branch: Option<String>,
    },
    /// Compare the run against another branch from now on.
    ChangeTarget(String),
    AbortConflicts,
}

impl ReviewAction {
    pub const fn operation(&self) -> ReviewOperation {
        match self {
            Self::Stage(_) => ReviewOperation::Stage,
            Self::Unstage(_) => ReviewOperation::Unstage,
            Self::Commit(_) => ReviewOperation::Commit,
            Self::Push => ReviewOperation::Push,
            Self::Pull => ReviewOperation::Pull,
            Self::DiscardAll => ReviewOperation::DiscardAll,
            Self::DiscardFiles(_) => ReviewOperation::DiscardFiles,
            Self::MergeRun { .. } => ReviewOperation::Merge,
            Self::RebaseRun { .. } => ReviewOperation::Rebase,
            Self::ChangeTarget(_) => ReviewOperation::ChangeTarget,
            Self::AbortConflicts => ReviewOperation::AbortConflicts,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingReviewAction {
    pub scope: backend_protocol::GitScope,
    pub action: ReviewAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewActionResult {
    pub scope: backend_protocol::GitScope,
    pub operation: ReviewOperation,
    pub result: Result<(), crate::git_error::GitError>,
}

/// Where the backend is, as the host reports it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum BackendState {
    /// Nothing started yet.
    #[default]
    Idle,
    Starting,
    /// Serving requests and resources.
    Ready,
    /// Startup failed; the message is user-facing.
    Failed(String),
}

impl BackendState {
    /// The state a host's `BackendStatus` event reports; an unknown phase
    /// reads as idle.
    pub fn from_status(phase: &str, message: Option<String>) -> Self {
        match phase {
            ui_core::host::BACKEND_STARTING => Self::Starting,
            ui_core::host::BACKEND_READY => Self::Ready,
            ui_core::host::BACKEND_FAILED => Self::Failed(message.unwrap_or_default()),
            _ => Self::Idle,
        }
    }
}

#[cfg(test)]
mod backend_state_tests {
    use super::BackendState;

    #[test]
    fn host_backend_statuses_map_to_states() {
        assert_eq!(
            BackendState::from_status("ready", None),
            BackendState::Ready
        );
        assert_eq!(
            BackendState::from_status("starting", None),
            BackendState::Starting
        );
        assert_eq!(
            BackendState::from_status("failed", Some("port in use".into())),
            BackendState::Failed("port in use".into())
        );
        assert_eq!(BackendState::from_status("idle", None), BackendState::Idle);
        assert_eq!(
            BackendState::from_status("rebooting", None),
            BackendState::Idle
        );
    }
}

/// The local revision whose writes the backend acknowledged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteReceipt {
    pub ui_revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteFailure {
    pub ui_revision: u64,
    pub errors: Vec<String>,
}

impl std::fmt::Display for WriteFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "UI revision {}: {}",
            self.ui_revision,
            self.errors.join("; ")
        )
    }
}
impl std::error::Error for WriteFailure {}
pub type WriteFlushResult = Result<WriteReceipt, WriteFailure>;

#[cfg(test)]
mod provider_snapshot_tests {
    use super::*;

    #[test]
    fn providers_follow_server_detection_and_keep_unknown_agents_on_refresh_failure() {
        let agents = backend_protocol::BaseCodingAgent::ALL
            .into_iter()
            .enumerate()
            .map(|(index, kind)| backend_protocol::CliStatus {
                name: kind.cli_name().into(),
                found: index % 2 == 0,
                path: None,
                source: None,
                version: None,
                install_hint: String::new(),
            })
            .chain(std::iter::once(backend_protocol::CliStatus {
                name: "future-agent".into(),
                found: true,
                path: None,
                source: None,
                version: None,
                install_hint: String::new(),
            }))
            .collect();
        let response = CliStatusResponse {
            agents,
            server_version: "test".into(),
            latest_release: None,
            update_available: false,
        };
        let ready = CliStatusState::Ready(response.clone()).providers();
        assert_eq!(ready.len(), 8);
        for (index, kind) in backend_protocol::BaseCodingAgent::ALL
            .into_iter()
            .enumerate()
        {
            assert_eq!(ready[index], (kind.label().into(), index % 2 == 0));
        }
        assert_eq!(ready[7], ("future-agent".into(), true));
        let failed = CliStatusState::Failed {
            error: "offline".into(),
            last_good: Some(response),
        };
        assert_eq!(failed.providers(), ready);
        assert!(CliStatusState::NotLoaded.providers().is_empty());
    }
}
