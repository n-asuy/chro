//! The runtime services layer (the reconstructed `services.rs`): everything
//! that is owned outside the UI widgets and started only after the first window
//! is visible. Nothing here blocks first paint.
//!
//! [`SharedApiState`] is the thread-safe bridge between the (main-thread)
//! workspace and the background drivers: request queues, optimistic state,
//! projections and generation checks live here. Process supervision, the hook
//! listener and the local operator API are desktop hosting in `crate::host::services`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value};
use uuid::Uuid;

use backend_protocol::{
    AppearanceConfig, DisplayEntry, ExecutorProfileId, NavProject, NotificationConfig,
    PathProbeScope, PreferencesPayload, ProjectId, RunConversationState, RunId, Task, TaskId,
    TaskSession, UpdateAppearanceConfigRequest, UpdateEditorConfigRequest,
    UpdateExecutorProfileRequest, UpdateNotificationConfigRequest, UpdatePreferencesRequest,
    WorkspaceScope,
};
use ui_core::host_events::HookEvent;

use crate::files_state::{
    FileDocumentState, FileResourceKey, ProjectSearchState, WorkspaceTreeState,
};
use crate::review_state::ReviewStore;
use crate::search_suggestions::FolderSuggestions;

mod api_conversation;
mod api_core;
mod api_integrations;
mod api_settings;
mod api_ui;
mod api_workspace;
mod app_event_driver;
pub(crate) mod backend;
pub(crate) mod backend_drivers;
mod card_stats;
mod cloud;
mod composer_suggestions;
mod feeds;
pub use cloud::{CloudAnswer, CloudOperation, CloudRequest};
mod remote_hosts;
pub use remote_hosts::{RemoteHostAnswer, RemoteHostOperation, RemoteHostRequest};
mod directory_map;
mod path_probes;
pub use directory_map::DirectorySnapshot;
mod conversation_driver;
mod nav_projection;
mod repo_followers;
mod request_handlers;
mod review;
mod session_driver;
mod session_icons;
mod types;
mod workspace_files;

pub use types::*;

// Drivers spawn, sleep and wait through this runtime; the host installs its
// executor and clock on the drivers' thread.
pub mod rt;

const INITIAL_CONVERSATION_HISTORY_RUN_COUNT: usize = 3;
// Historic replay health is measured as silence between frames. The server
// emits an immediate liveness marker before cold normalization and every
// subsequent frame re-arms this deadline, so a large healthy replay is never
// truncated while a truly wedged stream eventually becomes retryable.
const HISTORIC_RUN_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
struct ApiInner {
    cloud: cloud::CloudBridge,
    remote_hosts: remote_hosts::RemoteHostBridge,
    directories: directory_map::DirectoryRuntimeState,
    core: CoreApiState,
    conversation: ConversationApiState,
    integrations: IntegrationApiState,
    settings: SettingsApiState,
    workspace: WorkspaceApiState,
    ui: UiApiState,
}

struct CoreApiState {
    snapshot: ApiSnapshot,
    commands: Vec<ApiCommand>,
    /// The last ticket handed to a view command; the first is 1.
    last_command_ticket: u64,
    /// Outcomes of applied view commands, until the local API reads them.
    command_outcomes: HashMap<u64, CommandOutcome>,
    /// The window's accessibility tree as last published.
    accessibility: Option<std::sync::Arc<crate::accessibility::AccessibilitySnapshot>>,
    /// Sessions the window's tabs show that it has no row for, to ask the
    /// server about; and what it answered.
    pending_session_checks: HashSet<TaskId>,
    session_checks: Vec<SessionCheck>,
    /// Written by the backend supervisor task, not by the shell's `publish`,
    /// because backend state changes on the services thread.
    backend_phase: BackendState,
    /// One-shot commands from the server-owned global event bus. The stream
    /// itself is shared for the whole app, matching the original registry.
    ui_events: Vec<backend_protocol::UiEventPayload>,
    hook_events: Vec<HookEvent>,
    /// The left-dock session list, projected from the backend's live task
    /// stream on the services thread and pulled by the shell on its own.
    nav: Vec<NavProject>,
    /// Complete backend project list, including projects with zero tasks.
    projects: Vec<backend_protocol::Project>,
    pending_project_badge_colors: HashMap<ProjectId, Option<String>>,
    pending_path_probes: HashMap<PathProbeScope, Vec<String>>,
    path_probes: path_probes::PathProbeCache,
    tasks: Vec<Task>,
    task_stream_epoch: u64,
}

#[derive(Default)]
struct ConversationApiState {
    /// Titles the shell has asked to create as backend tasks; drained by the
    /// services thread, which owns the backend client and the project list.
    pending_prompts: Vec<QueuedPrompt>,
    /// One-shot submit/cancel lifecycle events. Keeping these separate from
    /// the task stream lets the renderer restore the exact local draft when a
    /// request is rejected before a run exists.
    prompt_dispatch_results: Vec<PromptDispatchResult>,
    /// A stop pressed while task creation is still in flight. The services
    /// task checks this after every provisioning await so a late create/send
    /// response cannot resurrect a submission the user already cancelled.
    prompt_cancel_intents: HashSet<Uuid>,
    /// Runs already returned for a tab. A create-window Stop that races just
    /// after the response is upgraded to an exact run cancellation here.
    resolved_prompt_runs: HashMap<Uuid, (TaskId, RunId)>,
    pending_prompt_cancels: Vec<PromptCancelRequest>,
    /// Full authoritative snapshots from each mounted task-runs stream.
    task_runs: HashMap<TaskId, TaskRunsState>,
    /// Run whose live log socket still owns the turn boundary for each task.
    /// A terminal DB patch cannot clear this; only the log protocol's
    /// `finished`, the socket ending, or a newer run taking ownership can.
    streaming_run_ids: HashMap<TaskId, RunId>,
    /// One-shot acknowledgements that bind an optimistic blank session tab to
    /// the backend task created for its first prompt.
    task_promotions: Vec<TaskPromotion>,
    /// Lossless per-run entry stores. These are flattened only after run order,
    /// live status, and persisted session prompts have all been reconciled.
    conversation_runs: HashMap<TaskId, HashMap<RunId, RunConversationState>>,
    /// Historic logs mirror the original three-run pagination contract.  The
    /// task-runs stream stays authoritative, while only the newest requested
    /// window is replayed and materialized into `conversation_runs`.
    conversation_history_limits: HashMap<TaskId, usize>,
    pending_history_loads: HashSet<TaskId>,
    fork_history_anchors: HashMap<TaskId, HashSet<Option<RunId>>>,
    historic_runs_loading: HashSet<RunId>,
    historic_runs_loaded: HashSet<RunId>,
    task_sessions: HashMap<TaskId, Vec<TaskSession>>,
    /// Each open session's `/streams/tasks/:id/queue`, in turn order.
    session_queues: HashMap<TaskId, Vec<backend_protocol::SessionQueueItem>>,
    pending_queue_withdrawals: Vec<(TaskId, Uuid)>,
    pending_queue_commands: Vec<SessionQueueCommand>,
    session_queue_results: Vec<SessionQueueCommandResult>,
    /// Project-scoped `/streams/task-drafts` snapshots. These are distinct
    /// from local tab prompt drafts: the backend collection represents task
    /// creation/retry/follow-up drafts produced by any connected client.
    task_drafts: HashMap<ProjectId, TaskDraftsState>,
    task_context_refs: HashMap<TaskId, Vec<backend_protocol::TaskContextRef>>,
    task_references: HashMap<TaskId, TaskReferencesState>,
    pending_reference_refreshes: HashSet<TaskId>,
    task_last_messages: HashMap<TaskId, backend_protocol::TaskLastMessageResponse>,
    conversation_entries: HashMap<TaskId, Arc<Vec<DisplayEntry>>>,
    dirty_conversation_entries: HashSet<TaskId>,
    conversation_streams: HashMap<TaskId, ConversationStreamState>,
    approvals: HashMap<TaskId, Vec<backend_protocol::ApprovalRecord>>,
    approval_runs: HashMap<TaskId, HashMap<RunId, Vec<backend_protocol::ApprovalRecord>>>,
    pending_approval_responses: Vec<PendingApprovalResponse>,
    approval_response_results: Vec<ApprovalResponseResult>,
    /// Tasks newly mounted by the shell. The services loop installs one
    /// independent follower per task, so split panes never evict each other.
    pending_open_tasks: Vec<TaskId>,
    /// One-shot deep-link resolutions for runs whose owning task is not yet
    /// mounted. The server returns run, task, and project atomically.
    pending_run_lookups: HashSet<RunId>,
    /// Debounced command-palette preview requests not yet started by the
    /// services loop. The revision is the task's exact `updated_at` value.
    pending_task_previews: Vec<TaskPreviewKey>,
    /// Cached preview states, keyed by task and guarded by its backend
    /// revision so an older response can never replace a newer selection.
    task_previews: HashMap<TaskId, TaskPreview>,
    /// Past preview turns are immutable and loaded only when the rail selects
    /// them. A pair is enough to key both pending work and the cache.
    pending_task_session_previews: HashSet<(TaskId, Uuid)>,
    task_session_previews: HashMap<(TaskId, Uuid), TaskSessionPreviewState>,
    /// Folder paths chosen from the project switcher and awaiting the
    /// idempotent `/rpc/projects/ensure` call.
    pending_project_paths: Vec<String>,
    /// One-shot project-open outcomes consumed by the shell.
    project_open_results: Vec<ProjectOpenResult>,
    pending_general_chat: bool,
    general_chat_results: Vec<Result<backend_protocol::Project, String>>,
    pending_task_status_changes: Vec<PendingTaskStatusChange>,
    pending_task_title_changes: HashMap<TaskId, String>,
    session_icons: session_icons::IconState,
    card_stats: card_stats::CardStats,
    task_title_results: Vec<TaskTitleResult>,
    pending_task_forks: Vec<PendingTaskFork>,
    task_fork_results: Vec<TaskForkResult>,
}

struct IntegrationApiState {
    pending_composer_suggestions: HashMap<Uuid, ComposerSuggestionRequest>,
    composer_suggestion_results: Vec<ComposerSuggestionResult>,
    pending_skills_panel: Option<SkillsPanelRequest>,
    skills_panel_results: Vec<SkillsPanelResult>,
    pending_gallery_loads: HashMap<WorkspaceScope, u64>,
    gallery_results: Vec<GalleryResult>,
    gallery_subscriptions: HashMap<WorkspaceScope, u64>,
    gallery_subscriptions_changed: bool,
    pending_gallery_video_thumbnails: HashSet<(WorkspaceScope, String)>,
    gallery_video_thumbnail_results: Vec<GalleryVideoThumbnailResult>,
    pending_mobile: Vec<crate::mobile_pairing::MobileRequest>,
    mobile_results: Vec<crate::mobile_pairing::MobileResult>,
    pending_mcp_config: Option<McpConfigRequest>,
    mcp_config_results: Vec<McpConfigResult>,
    pending_mcp_save: Option<McpSaveRequest>,
    mcp_save_results: Vec<McpSaveResult>,
    pending_mcp_status: Option<McpStatusRequest>,
    mcp_status_results: Vec<McpStatusResult>,
    pending_pi_credentials: Option<PiCredentialsRequest>,
    pi_credentials_results: Vec<PiCredentialsResult>,
    pending_pi_credential_mutation: Option<PiCredentialMutationRequest>,
    pi_credential_mutation_results: Vec<PiCredentialMutationResult>,
    pending_merge_settings: Option<MergeSettingsRequest>,
    merge_settings_results: Vec<MergeSettingsResult>,
    pending_merge_settings_save: Option<MergeSettingsSaveRequest>,
    merge_settings_save_results: Vec<MergeSettingsSaveResult>,
    pending_worktree_diagnostics: Option<WorktreeDiagnosticsRequest>,
    worktree_diagnostics_results: Vec<WorktreeDiagnosticsResult>,
    pending_worktree_cleanup: Option<WorktreeCleanupRequest>,
    worktree_cleanup_results: Vec<WorktreeCleanupResult>,
    pending_feature_flags: Option<FeatureFlagsRequest>,
    feature_flags_results: Vec<FeatureFlagsResult>,
    pending_project_branches: HashMap<Uuid, ProjectBranchesRequest>,
    project_branches_results: Vec<ProjectBranchesResult>,
    pending_image_uploads: Vec<PendingImageUpload>,
    image_upload_results: Vec<ImageUploadResult>,
    pending_image_deletes: Vec<Uuid>,
    pending_image_metadata: HashSet<String>,
    image_metadata: HashMap<String, ImageMetadataState>,
    pending_review_refreshes: HashMap<backend_protocol::GitScope, u64>,
    pending_review_actions: Vec<PendingReviewAction>,
    review_action_results: Vec<ReviewActionResult>,
    review_subscription_scope: Option<backend_protocol::GitScope>,
    review_subscription_changed: bool,
    run_diff_subscription: Option<RunId>,
    run_diff_subscription_changed: bool,
    review_store: ReviewStore,
    executor_catalog: ExecutorCatalogState,
    executor_profile_update: ExecutorProfileUpdateState,
    pending_agent_models_refresh: bool,
    agent_models_refreshing: bool,
    pending_executor_profile_update: Option<UpdateExecutorProfileRequest>,
    /// The default agent changed elsewhere (`chro settings`); read it again.
    executor_profile_reload: bool,
    task_executor_profiles: HashMap<TaskId, ExecutorProfileId>,
    cli_status: CliStatusState,
    pending_cli_status_refresh: bool,
    launch_requests: Vec<crate::agent_launch_settings::LaunchRequest>,
    launch_results: Vec<crate::agent_launch_settings::LaunchResult>,
    executor_install_status: ExecutorInstallStatusState,
    pending_executor_install_status_refresh: bool,
}

struct SettingsApiState {
    appearance_config: AppearanceConfigState,
    pending_appearance_config_refresh: bool,
    pending_appearance_config_update: Option<UpdateAppearanceConfigRequest>,
    appearance_config_rollback: Option<AppearanceConfig>,
    appearance_in_flight: bool,
    editor_config: EditorConfigState,
    pending_editor_config_refresh: bool,
    pending_editor_config_update: Option<UpdateEditorConfigRequest>,
    editor_config_rollback: Option<backend_protocol::EditorConfig>,
    editor_in_flight: bool,
    editor_in_flight_update: bool,
    preferences: PreferencesState,
    pending_preferences_refresh: bool,
    pending_preferences_update: Option<UpdatePreferencesRequest>,
    preferences_rollback: Option<PreferencesPayload>,
    notification_config: NotificationConfigState,
    pending_notification_config_refresh: bool,
    pending_notification_config_update: Option<UpdateNotificationConfigRequest>,
    notification_config_rollback: Option<NotificationConfig>,
}

#[derive(Default)]
struct WorkspaceApiState {
    cdp_browser_desired: HashMap<Uuid, CdpBrowserSpec>,
    cdp_browser_desired_changed: bool,
    pending_cdp_browser_commands: Vec<CdpBrowserCommand>,
    cdp_browser_statuses: HashMap<Uuid, CdpBrowserStatus>,
    cdp_browser_frames: HashMap<Uuid, CdpBrowserFrame>,
    attached_workspace_roots:
        HashMap<WorkspaceScope, Vec<crate::files_state::AttachedWorkspaceRoot>>,
    workspace_tree_subscription: Option<WorkspaceScope>,
    workspace_tree_subscription_changed: bool,
    workspace_trees: HashMap<WorkspaceScope, WorkspaceTreeState>,
    dirty_workspace_trees: HashSet<WorkspaceScope>,
    workspace_tree_generations: HashMap<WorkspaceScope, u64>,
    pending_workspace_tree_loads: HashMap<(WorkspaceScope, Option<String>), u64>,
    file_documents: HashMap<FileResourceKey, FileDocumentState>,
    dirty_file_documents: HashSet<FileResourceKey>,
    file_document_generations: HashMap<FileResourceKey, u64>,
    pending_file_document_loads: HashMap<FileResourceKey, (u64, bool)>,
    pending_cbase_queries: HashMap<FileResourceKey, CbaseQueryLoadRequest>,
    cbase_query_results: Vec<CbaseQueryResult>,
    pending_cbase_persists: HashMap<FileResourceKey, CbasePersistLoadRequest>,
    cbase_persist_results: Vec<CbasePersistResult>,
    pending_cbase_property_mutations: Vec<CbasePropertyMutationRequest>,
    cbase_property_mutation_results: Vec<CbasePropertyMutationResult>,
    cbase_subscriptions: HashSet<ProjectId>,
    cbase_subscriptions_changed: bool,
    open_document_subscriptions: HashSet<WorkspaceScope>,
    open_document_subscriptions_changed: bool,
    open_document_invalidations: Vec<OpenDocumentInvalidation>,
    cbase_invalidations: Vec<CbaseInvalidation>,
    project_searches: HashMap<ProjectId, ProjectSearchState>,
    project_search_generations: HashMap<ProjectId, u64>,
    pending_project_searches: HashMap<ProjectId, FileSearchRequest>,
    project_folder_suggestions: HashMap<ProjectId, FolderSuggestions>,
    project_folder_suggestion_generations: HashMap<ProjectId, u64>,
    pending_project_folder_suggestions: HashMap<ProjectId, FolderSuggestionRequest>,
    pending_editor_link_searches: Vec<EditorLinkSearchRequest>,
    editor_link_search_results: Vec<EditorLinkSearchResult>,
    pending_workspace_file_operations: Vec<WorkspaceFileOperationRequest>,
    /// Operations queued or in flight: requested and not yet published.
    unsettled_workspace_file_operations: HashSet<Uuid>,
    workspace_file_operation_results: Vec<WorkspaceFileOperationResult>,
    workspace_file_operation_progress: HashMap<Uuid, WorkspaceFileOperationProgress>,
}

#[derive(Default)]
struct UiApiState {
    /// Backend-owned UI state loaded after readiness, polled for attached-root
    /// changes and refreshed after every successful patch. `None` distinguishes
    /// not-yet-hydrated from an intentionally empty document.
    ui_state: Option<Map<String, Value>>,
    /// None until an envelope arrives; Some(None) is a legacy backend.
    database: Option<Option<String>>,
    /// Coalesced renderer writes. A newer value for the same key replaces an
    /// older value before the 500 ms parity debounce expires.
    pending_ui_writes: Map<String, Value>,
    /// Monotonic change token for the UI-facing feed. The shell checks this
    /// before cloning nav/conversation payloads.
    revision: u64,
    write_flushes: Vec<WriteFlush>,
}

/// A caller waiting for the window's queued writes to reach the backend.
struct WriteFlush {
    /// File operations queued or in flight when the flush was asked for.
    awaiting: HashSet<Uuid>,
    ui_state_written: bool,
    done: rt::sync::oneshot::Sender<()>,
}

impl Default for CoreApiState {
    fn default() -> Self {
        Self {
            snapshot: ApiSnapshot::default(),
            commands: Vec::new(),
            last_command_ticket: 0,
            command_outcomes: HashMap::new(),
            accessibility: None,
            pending_session_checks: HashSet::new(),
            session_checks: Vec::new(),
            backend_phase: BackendState::Idle,
            ui_events: Vec::new(),
            hook_events: Vec::new(),
            nav: Vec::new(),
            projects: Vec::new(),
            pending_project_badge_colors: HashMap::new(),
            pending_path_probes: HashMap::new(),
            path_probes: path_probes::PathProbeCache::default(),
            tasks: Vec::new(),
            task_stream_epoch: 0,
        }
    }
}

impl Default for IntegrationApiState {
    fn default() -> Self {
        Self {
            pending_composer_suggestions: HashMap::new(),
            composer_suggestion_results: Vec::new(),
            pending_skills_panel: None,
            skills_panel_results: Vec::new(),
            pending_gallery_loads: HashMap::new(),
            gallery_results: Vec::new(),
            gallery_subscriptions: HashMap::new(),
            gallery_subscriptions_changed: false,
            pending_gallery_video_thumbnails: HashSet::new(),
            gallery_video_thumbnail_results: Vec::new(),
            pending_mobile: Vec::new(),
            mobile_results: Vec::new(),
            pending_mcp_config: None,
            mcp_config_results: Vec::new(),
            pending_mcp_save: None,
            mcp_save_results: Vec::new(),
            pending_mcp_status: None,
            mcp_status_results: Vec::new(),
            pending_pi_credentials: None,
            pi_credentials_results: Vec::new(),
            pending_pi_credential_mutation: None,
            pi_credential_mutation_results: Vec::new(),
            pending_merge_settings: None,
            merge_settings_results: Vec::new(),
            pending_merge_settings_save: None,
            merge_settings_save_results: Vec::new(),
            pending_worktree_diagnostics: None,
            worktree_diagnostics_results: Vec::new(),
            pending_worktree_cleanup: None,
            worktree_cleanup_results: Vec::new(),
            pending_feature_flags: None,
            feature_flags_results: Vec::new(),
            pending_project_branches: HashMap::new(),
            project_branches_results: Vec::new(),
            pending_image_uploads: Vec::new(),
            image_upload_results: Vec::new(),
            pending_image_deletes: Vec::new(),
            pending_image_metadata: HashSet::new(),
            image_metadata: HashMap::new(),
            pending_review_refreshes: HashMap::new(),
            pending_review_actions: Vec::new(),
            review_action_results: Vec::new(),
            review_subscription_scope: None,
            review_subscription_changed: false,
            run_diff_subscription: None,
            run_diff_subscription_changed: false,
            review_store: ReviewStore::default(),
            executor_catalog: ExecutorCatalogState::Loading,
            executor_profile_update: ExecutorProfileUpdateState::Idle,
            pending_agent_models_refresh: false,
            agent_models_refreshing: false,
            pending_executor_profile_update: None,
            executor_profile_reload: false,
            task_executor_profiles: HashMap::new(),
            cli_status: CliStatusState::NotLoaded,
            pending_cli_status_refresh: false,
            launch_requests: Vec::new(),
            launch_results: Vec::new(),
            executor_install_status: ExecutorInstallStatusState::NotLoaded,
            pending_executor_install_status_refresh: false,
        }
    }
}

impl Default for SettingsApiState {
    fn default() -> Self {
        Self {
            appearance_config: AppearanceConfigState::NotLoaded,
            pending_appearance_config_refresh: false,
            pending_appearance_config_update: None,
            appearance_config_rollback: None,
            appearance_in_flight: false,
            editor_config: EditorConfigState::NotLoaded,
            pending_editor_config_refresh: false,
            pending_editor_config_update: None,
            editor_config_rollback: None,
            editor_in_flight: false,
            editor_in_flight_update: false,
            preferences: PreferencesState::NotLoaded,
            pending_preferences_refresh: false,
            pending_preferences_update: None,
            preferences_rollback: None,
            notification_config: NotificationConfigState::NotLoaded,
            pending_notification_config_refresh: false,
            pending_notification_config_update: None,
            notification_config_rollback: None,
        }
    }
}

/// Thread-safe bridge: the shell `publish`es a snapshot and `drain_commands`,
/// while the background API reads the snapshot and enqueues commands.
#[derive(Clone, Default)]
pub struct SharedApiState {
    inner: Arc<Mutex<ApiInner>>,
    launch_metrics: Option<crate::metrics::LaunchMetrics>,
    /// Wakes the owning shell as soon as the UI-facing revision changes.
    /// `Notify` deliberately coalesces bursts: the consumer always drains the
    /// latest snapshot, so one outstanding permit is sufficient.
    ui_feed_notify: Arc<rt::sync::Notify>,
    ui_flush_notify: Arc<rt::sync::Notify>,
}

#[cfg(test)]
mod suites;
