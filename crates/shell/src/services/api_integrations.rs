use std::collections::HashMap;
use std::time::Duration;

use backend_protocol::{
    CliStatusResponse, ExecutorInstallStatusResult, ExecutorProfileEnvelope, PiModelOption, RunId,
    UpdateExecutorProfileRequest, WorkspaceScope,
};
use uuid::Uuid;

use crate::review_state::{RefreshTrigger, ReviewOperation, ReviewSnapshot};

/// How often a review refresh fetches diffs no surface shows.
const HIDDEN_REVIEW_DIFF_INTERVAL: Duration = Duration::from_secs(10);

use super::{
    CliStatusState, ComposerSuggestionRequest, ComposerSuggestionResult, ExecutorCatalogState,
    ExecutorInstallStatusState, ExecutorProfileUpdateState, FeatureFlagsRequest,
    FeatureFlagsResult, GalleryResult, GalleryVideoThumbnailResult, ImageMetadataState,
    ImageUploadResult, McpConfigRequest, McpConfigResult, McpSaveRequest, McpSaveResult,
    McpStatusRequest, McpStatusResult, MergeSettingsRequest, MergeSettingsResult,
    MergeSettingsSaveRequest, MergeSettingsSaveResult, PendingImageUpload, PendingReviewAction,
    PiCredentialMutationRequest, PiCredentialMutationResult, PiCredentialsRequest,
    PiCredentialsResult, ProjectBranchesRequest, ProjectBranchesResult, ReviewAction,
    ReviewActionResult, SharedApiState, SkillsPanelRequest, SkillsPanelResult,
    WorktreeCleanupRequest, WorktreeCleanupResult, WorktreeDiagnosticsRequest,
    WorktreeDiagnosticsResult,
};

impl SharedApiState {
    pub fn request_composer_suggestions(&self, request: ComposerSuggestionRequest) {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_composer_suggestions
            .insert(request.tab_id, request);
    }

    pub fn drain_composer_suggestions(&self) -> Vec<ComposerSuggestionRequest> {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_composer_suggestions
            .drain()
            .map(|(_, request)| request)
            .collect()
    }

    pub fn publish_composer_suggestions(&self, result: ComposerSuggestionResult) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.composer_suggestion_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    /// Keep only the newest panel scan. Project switches can happen while the
    /// previous workspace is still being inspected, and its result must never
    /// replace the newly selected workspace's skills.
    pub fn request_skills_panel(&self, request: SkillsPanelRequest) {
        self.inner.lock().unwrap().integrations.pending_skills_panel = Some(request);
    }

    pub fn drain_skills_panel(&self) -> Option<SkillsPanelRequest> {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_skills_panel
            .take()
    }

    pub fn publish_skills_panel(&self, result: SkillsPanelResult) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.skills_panel_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_gallery(&self, scope: WorkspaceScope, generation: u64) {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_gallery_loads
            .insert(scope, generation);
    }

    pub fn drain_gallery_loads(&self) -> Vec<(WorkspaceScope, u64)> {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_gallery_loads
            .drain()
            .collect()
    }

    pub fn publish_gallery(&self, result: GalleryResult) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.gallery_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    /// Keep repository-event followers aligned with the gallery tabs that are
    /// currently mounted. The generation travels with the subscription so an
    /// event from a closing or refreshed scope can never replace newer tiles.
    pub fn sync_gallery_subscriptions(&self, subscriptions: HashMap<WorkspaceScope, u64>) {
        let mut inner = self.inner.lock().unwrap();
        if inner.integrations.gallery_subscriptions == subscriptions {
            return;
        }
        inner.integrations.gallery_subscriptions = subscriptions;
        inner.integrations.gallery_subscriptions_changed = true;
    }

    pub fn take_gallery_subscription_change(&self) -> Option<HashMap<WorkspaceScope, u64>> {
        let mut inner = self.inner.lock().unwrap();
        if !inner.integrations.gallery_subscriptions_changed {
            return None;
        }
        inner.integrations.gallery_subscriptions_changed = false;
        Some(inner.integrations.gallery_subscriptions.clone())
    }

    pub fn request_gallery_video_thumbnail(&self, scope: WorkspaceScope, relative_path: String) {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_gallery_video_thumbnails
            .insert((scope, relative_path));
    }

    pub fn drain_gallery_video_thumbnails(&self) -> Vec<(WorkspaceScope, String)> {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_gallery_video_thumbnails
            .drain()
            .collect()
    }

    pub fn publish_gallery_video_thumbnail(&self, result: GalleryVideoThumbnailResult) {
        let mut inner = self.inner.lock().unwrap();
        inner
            .integrations
            .gallery_video_thumbnail_results
            .push(result);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_mobile(&self, request: crate::mobile_pairing::MobileRequest) {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_mobile
            .push(request);
    }

    pub fn drain_mobile(&self) -> Vec<crate::mobile_pairing::MobileRequest> {
        std::mem::take(&mut self.inner.lock().unwrap().integrations.pending_mobile)
    }

    pub fn publish_mobile(&self, result: crate::mobile_pairing::MobileResult) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.mobile_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_mcp_config(&self, request: McpConfigRequest) {
        self.inner.lock().unwrap().integrations.pending_mcp_config = Some(request);
    }

    pub fn drain_mcp_config(&self) -> Option<McpConfigRequest> {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_mcp_config
            .take()
    }

    pub fn publish_mcp_config(&self, result: McpConfigResult) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.mcp_config_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_mcp_save(&self, request: McpSaveRequest) {
        self.inner.lock().unwrap().integrations.pending_mcp_save = Some(request);
    }

    pub fn drain_mcp_save(&self) -> Option<McpSaveRequest> {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_mcp_save
            .take()
    }

    pub fn publish_mcp_save(&self, result: McpSaveResult) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.mcp_save_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_mcp_status(&self, request: McpStatusRequest) {
        self.inner.lock().unwrap().integrations.pending_mcp_status = Some(request);
    }

    pub fn drain_mcp_status(&self) -> Option<McpStatusRequest> {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_mcp_status
            .take()
    }

    pub fn publish_mcp_status(&self, result: McpStatusResult) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.mcp_status_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_pi_credentials(&self, request: PiCredentialsRequest) {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_pi_credentials = Some(request);
    }

    pub fn drain_pi_credentials(&self) -> Option<PiCredentialsRequest> {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_pi_credentials
            .take()
    }

    pub fn publish_pi_credentials(&self, result: PiCredentialsResult) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.pi_credentials_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_pi_credential_mutation(&self, request: PiCredentialMutationRequest) {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_pi_credential_mutation = Some(request);
    }

    pub fn drain_pi_credential_mutation(&self) -> Option<PiCredentialMutationRequest> {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_pi_credential_mutation
            .take()
    }

    pub fn publish_pi_credential_mutation(&self, result: PiCredentialMutationResult) {
        let mut inner = self.inner.lock().unwrap();
        inner
            .integrations
            .pi_credential_mutation_results
            .push(result);
        self.bump_ui_revision(&mut inner);
    }

    pub fn publish_pi_models(&self, pi_models: Vec<PiModelOption>) {
        let mut inner = self.inner.lock().unwrap();
        let changed = inner
            .integrations
            .executor_catalog
            .update(|catalog| match catalog {
                ExecutorCatalogState::Ready {
                    pi_models: current, ..
                } if *current != pi_models => {
                    *current = pi_models;
                    true
                }
                _ => false,
            });
        if changed {
            self.bump_ui_revision(&mut inner);
        }
    }

    pub fn request_merge_settings(&self, request: MergeSettingsRequest) {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_merge_settings = Some(request);
    }

    pub fn drain_merge_settings(&self) -> Option<MergeSettingsRequest> {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_merge_settings
            .take()
    }

    pub fn publish_merge_settings(&self, result: MergeSettingsResult) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.merge_settings_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_merge_settings_save(&self, request: MergeSettingsSaveRequest) {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_merge_settings_save = Some(request);
    }

    pub fn drain_merge_settings_save(&self) -> Option<MergeSettingsSaveRequest> {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_merge_settings_save
            .take()
    }

    pub fn publish_merge_settings_save(&self, result: MergeSettingsSaveResult) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.merge_settings_save_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_worktree_diagnostics(&self, request: WorktreeDiagnosticsRequest) {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_worktree_diagnostics = Some(request);
    }

    pub fn drain_worktree_diagnostics(&self) -> Option<WorktreeDiagnosticsRequest> {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_worktree_diagnostics
            .take()
    }

    pub fn publish_worktree_diagnostics(&self, result: WorktreeDiagnosticsResult) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.worktree_diagnostics_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_worktree_cleanup(&self, request: WorktreeCleanupRequest) {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_worktree_cleanup = Some(request);
    }

    pub fn drain_worktree_cleanup(&self) -> Option<WorktreeCleanupRequest> {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_worktree_cleanup
            .take()
    }

    pub fn publish_worktree_cleanup(&self, result: WorktreeCleanupResult) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.worktree_cleanup_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_feature_flags(&self, request: FeatureFlagsRequest) {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_feature_flags = Some(request);
    }

    pub fn drain_feature_flags(&self) -> Option<FeatureFlagsRequest> {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_feature_flags
            .take()
    }

    pub fn publish_feature_flags(&self, result: FeatureFlagsResult) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.feature_flags_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_project_branches(&self, request: ProjectBranchesRequest) {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_project_branches
            .insert(request.tab_id, request);
    }

    pub fn drain_project_branches(&self) -> Vec<ProjectBranchesRequest> {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_project_branches
            .drain()
            .map(|(_, request)| request)
            .collect()
    }

    pub fn publish_project_branches(&self, result: ProjectBranchesResult) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.project_branches_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_image_upload(&self, upload: PendingImageUpload) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.pending_image_uploads.retain(|pending| {
            pending.tab_id != upload.tab_id || pending.client_id != upload.client_id
        });
        inner.integrations.pending_image_uploads.push(upload);
    }

    pub fn drain_image_uploads(&self) -> Vec<PendingImageUpload> {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .integrations
                .pending_image_uploads,
        )
    }

    pub fn publish_image_upload_result(&self, result: ImageUploadResult) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.image_upload_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_image_delete(&self, image_id: Uuid) {
        let mut inner = self.inner.lock().unwrap();
        if !inner.integrations.pending_image_deletes.contains(&image_id) {
            inner.integrations.pending_image_deletes.push(image_id);
        }
    }

    pub fn drain_image_deletes(&self) -> Vec<Uuid> {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .integrations
                .pending_image_deletes,
        )
    }

    pub fn request_image_metadata(&self, path: String) {
        if !path.starts_with(".chro-context/") {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        if inner.integrations.image_metadata.contains_key(&path)
            || inner.integrations.pending_image_metadata.contains(&path)
        {
            return;
        }
        inner
            .integrations
            .pending_image_metadata
            .insert(path.clone());
        inner
            .integrations
            .image_metadata
            .insert(path, ImageMetadataState::Loading);
        self.bump_ui_revision(&mut inner);
    }

    pub fn drain_image_metadata(&self) -> Vec<String> {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_image_metadata
            .drain()
            .collect()
    }

    pub fn publish_image_metadata(&self, path: String, state: ImageMetadataState) {
        let mut inner = self.inner.lock().unwrap();
        if inner.integrations.image_metadata.get(&path) != Some(&state) {
            inner.integrations.image_metadata.insert(path, state);
            self.bump_ui_revision(&mut inner);
        }
    }

    /// Coalesce refreshes per exact repository scope. The generation is
    /// allocated before background work begins so a slow response can never
    /// replace a newer manual/repo-event refresh.
    pub fn request_review_refresh(
        &self,
        scope: backend_protocol::GitScope,
        trigger: RefreshTrigger,
    ) -> u64 {
        let mut inner = self.inner.lock().unwrap();
        let generation = inner
            .integrations
            .review_store
            .begin_refresh(scope, trigger);
        inner
            .integrations
            .pending_review_refreshes
            .insert(scope, generation);
        self.bump_ui_revision(&mut inner);
        generation
    }

    /// The branch the scope's review compares against, once a refresh named it.
    pub fn review_base_branch(&self, scope: backend_protocol::GitScope) -> Option<String> {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .review_store
            .state(scope)
            .and_then(|state| state.snapshot.base_branch.clone())
    }

    pub fn drain_review_refreshes(&self) -> Vec<(backend_protocol::GitScope, u64)> {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_review_refreshes
            .drain()
            .collect()
    }

    pub fn publish_review_refresh(
        &self,
        scope: backend_protocol::GitScope,
        generation: u64,
        result: Result<ReviewSnapshot, String>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        if inner
            .integrations
            .review_store
            .apply_refresh(scope, generation, result)
        {
            self.bump_ui_revision(&mut inner);
        }
    }

    /// Keep the background repo-event socket aligned with the one review
    /// surface currently mounted by the native shell. This is idempotent so
    /// the 100 ms UI bridge poll does not churn sockets.
    pub fn set_review_subscription(&self, scope: Option<backend_protocol::GitScope>) {
        let mut inner = self.inner.lock().unwrap();
        if inner.integrations.review_subscription_scope != scope {
            inner.integrations.review_subscription_scope = scope;
            inner.integrations.review_subscription_changed = true;
        }
    }

    /// Whether a surface listing the subscribed scope's diffs (the source
    /// control panel, a diff tab, a file with change markers) is on screen.
    /// Showing them refreshes the review at once.
    pub fn set_review_diffs_visible(&self, visible: bool) {
        let shown_scope = {
            let mut inner = self.inner.lock().unwrap();
            let integrations = &mut inner.integrations;
            let shown = visible && !integrations.review_diffs_visible;
            integrations.review_diffs_visible = visible;
            integrations.review_subscription_scope.filter(|_| shown)
        };
        if let Some(scope) = shown_scope {
            self.request_review_refresh(scope, RefreshTrigger::Background);
        }
    }

    /// Whether a review refresh of `scope` starting at `now` fetches the
    /// diffs, which are the bulk of a refresh. Shown diffs are fetched every
    /// time; hidden ones (still summarised for the local API) at most every
    /// [`HIDDEN_REVIEW_DIFF_INTERVAL`], and the refresh keeps the last ones.
    pub fn claim_review_diffs(
        &self,
        scope: backend_protocol::GitScope,
        now: ui_core::host::Tick,
    ) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let integrations = &mut inner.integrations;
        let shown = integrations.review_diffs_visible
            && integrations.review_subscription_scope == Some(scope);
        let due = integrations
            .review_diffs_loaded_at
            .get(&scope)
            .is_none_or(|loaded| now >= loaded.saturating_add(HIDDEN_REVIEW_DIFF_INTERVAL));
        if shown || due {
            integrations.review_diffs_loaded_at.insert(scope, now);
        }
        shown || due
    }

    pub fn take_review_subscription_change(&self) -> Option<Option<backend_protocol::GitScope>> {
        let mut inner = self.inner.lock().unwrap();
        if !inner.integrations.review_subscription_changed {
            return None;
        }
        inner.integrations.review_subscription_changed = false;
        Some(inner.integrations.review_subscription_scope)
    }

    pub fn set_run_diff_subscription(&self, run_id: Option<RunId>) {
        let mut inner = self.inner.lock().unwrap();
        if inner.integrations.run_diff_subscription != run_id {
            inner.integrations.run_diff_subscription = run_id;
            inner.integrations.run_diff_subscription_changed = true;
        }
    }

    pub fn take_run_diff_subscription_change(&self) -> Option<Option<RunId>> {
        let mut inner = self.inner.lock().unwrap();
        if !inner.integrations.run_diff_subscription_changed {
            return None;
        }
        inner.integrations.run_diff_subscription_changed = false;
        Some(inner.integrations.run_diff_subscription)
    }

    pub fn publish_run_diff_loading(&self, run_id: RunId) {
        let mut inner = self.inner.lock().unwrap();
        if inner
            .integrations
            .review_store
            .begin_live_diff(backend_protocol::GitScope::Run(run_id))
        {
            self.bump_ui_revision(&mut inner);
        }
    }

    pub fn publish_run_diff(&self, run_id: RunId, diffs: Vec<backend_protocol::WorkingDiffEntry>) {
        let mut inner = self.inner.lock().unwrap();
        if inner
            .integrations
            .review_store
            .apply_live_diff(backend_protocol::GitScope::Run(run_id), diffs)
        {
            self.bump_ui_revision(&mut inner);
        }
    }

    pub fn publish_run_diff_disconnected(&self, run_id: RunId, error: Option<String>) {
        let mut inner = self.inner.lock().unwrap();
        if inner
            .integrations
            .review_store
            .disconnect_live_diff(backend_protocol::GitScope::Run(run_id), error)
        {
            self.bump_ui_revision(&mut inner);
        }
    }

    pub fn request_review_action(
        &self,
        scope: backend_protocol::GitScope,
        action: ReviewAction,
    ) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if inner
            .integrations
            .review_store
            .state(scope)
            .is_some_and(|state| state.active_operation.is_some())
        {
            return false;
        }
        let operation = action.operation();
        inner
            .integrations
            .review_store
            .begin_operation(scope, operation);
        inner
            .integrations
            .pending_review_actions
            .push(PendingReviewAction { scope, action });
        self.bump_ui_revision(&mut inner);
        true
    }

    pub fn drain_review_actions(&self) -> Vec<PendingReviewAction> {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .integrations
                .pending_review_actions,
        )
    }

    pub fn publish_review_action_result(
        &self,
        scope: backend_protocol::GitScope,
        operation: ReviewOperation,
        result: Result<(), crate::git_error::GitError>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        inner
            .integrations
            .review_store
            .finish_operation(scope, operation, result.clone());
        inner
            .integrations
            .review_action_results
            .push(ReviewActionResult {
                scope,
                operation,
                result,
            });
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_agent_models_refresh(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.pending_agent_models_refresh = true;
    }

    pub fn drain_agent_models_refresh(&self) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if inner.integrations.agent_models_refreshing {
            return false;
        }
        let pending = std::mem::take(&mut inner.integrations.pending_agent_models_refresh);
        inner.integrations.agent_models_refreshing = pending;
        pending
    }

    pub fn publish_agent_models(
        &self,
        models: Vec<server_contract::model_catalog::AgentModelOption>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.agent_models_refreshing = false;
        let changed = inner
            .integrations
            .executor_catalog
            .update(|catalog| match catalog {
                ExecutorCatalogState::Ready { agent_models, .. }
                    if !models.is_empty() && *agent_models != models =>
                {
                    *agent_models = models;
                    true
                }
                _ => false,
            });
        if changed {
            self.bump_ui_revision(&mut inner);
        }
    }

    pub fn publish_executor_catalog(&self, state: ExecutorCatalogState) {
        let mut inner = self.inner.lock().unwrap();
        if inner.integrations.executor_catalog.set(state) {
            self.bump_ui_revision(&mut inner);
        }
    }

    pub fn request_executor_profile_update(&self, request: UpdateExecutorProfileRequest) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if matches!(
            *inner.integrations.executor_profile_update,
            ExecutorProfileUpdateState::Saving
        ) || inner.integrations.pending_executor_profile_update.is_some()
        {
            return false;
        }
        inner.integrations.pending_executor_profile_update = Some(request);
        inner
            .integrations
            .executor_profile_update
            .set(ExecutorProfileUpdateState::Saving);
        self.bump_ui_revision(&mut inner);
        true
    }

    /// Read the default agent again, as it may have changed outside this
    /// window. A save in flight answers with the profile anyway.
    pub fn request_executor_profile(&self) {
        let mut inner = self.inner.lock().unwrap();
        if inner.integrations.pending_executor_profile_update.is_none() {
            inner.integrations.executor_profile_reload = true;
            self.bump_ui_revision(&mut inner);
        }
    }

    pub fn drain_executor_profile_reload(&self) -> bool {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .integrations
                .executor_profile_reload,
        )
    }

    pub fn drain_executor_profile_update(&self) -> Option<UpdateExecutorProfileRequest> {
        self.inner
            .lock()
            .unwrap()
            .integrations
            .pending_executor_profile_update
            .take()
    }

    pub fn publish_executor_profile_update(&self, result: Result<ExecutorProfileEnvelope, String>) {
        let mut inner = self.inner.lock().unwrap();
        match result {
            Ok(envelope) => {
                let pi_models = match &*inner.integrations.executor_catalog {
                    ExecutorCatalogState::Ready { pi_models, .. } => pi_models.clone(),
                    ExecutorCatalogState::Loading | ExecutorCatalogState::Failed(_) => Vec::new(),
                };
                let agent_models = match &*inner.integrations.executor_catalog {
                    ExecutorCatalogState::Ready { agent_models, .. } => agent_models.clone(),
                    _ => server_contract::model_catalog::bundled_models(),
                };
                inner
                    .integrations
                    .executor_catalog
                    .set(ExecutorCatalogState::Ready {
                        envelope,
                        pi_models,
                        agent_models,
                    });
                inner
                    .integrations
                    .executor_profile_update
                    .set(ExecutorProfileUpdateState::Idle);
            }
            Err(error) => {
                inner
                    .integrations
                    .executor_profile_update
                    .set(ExecutorProfileUpdateState::Failed(error));
            }
        }
        self.bump_ui_revision(&mut inner);
    }

    /// The original title-bar menu probes lazily on first open and on explicit
    /// refresh. Requests coalesce while a five-second version probe is active.
    pub fn request_cli_status(&self) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let previous = match &*inner.integrations.cli_status {
            CliStatusState::Loading(_) => return false,
            CliStatusState::Ready(status) => Some(status.clone()),
            CliStatusState::Failed { last_good, .. } => last_good.clone(),
            CliStatusState::NotLoaded => None,
        };
        inner
            .integrations
            .cli_status
            .set(CliStatusState::Loading(previous));
        inner.integrations.pending_cli_status_refresh = true;
        self.bump_ui_revision(&mut inner);
        true
    }

    pub fn drain_cli_status_refresh(&self) -> bool {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .integrations
                .pending_cli_status_refresh,
        )
    }

    pub fn publish_cli_status(&self, result: Result<CliStatusResponse, String>) {
        let mut inner = self.inner.lock().unwrap();
        let last_good = match &*inner.integrations.cli_status {
            CliStatusState::Loading(previous) => previous.clone(),
            CliStatusState::Ready(status) => Some(status.clone()),
            CliStatusState::Failed { last_good, .. } => last_good.clone(),
            CliStatusState::NotLoaded => None,
        };
        inner.integrations.cli_status.set(match result {
            Ok(status) => CliStatusState::Ready(status),
            Err(error) => CliStatusState::Failed { last_good, error },
        });
        self.bump_ui_revision(&mut inner);
    }

    /// Onboarding probes use the executor-specific endpoint because it also
    /// reports Git and resolves PATH exactly as task execution will.
    pub fn request_executor_install_status(&self) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let previous = match &*inner.integrations.executor_install_status {
            ExecutorInstallStatusState::Loading(_) => return false,
            ExecutorInstallStatusState::Ready(status) => Some(status.clone()),
            ExecutorInstallStatusState::Failed { last_good, .. } => last_good.clone(),
            ExecutorInstallStatusState::NotLoaded => None,
        };
        inner
            .integrations
            .executor_install_status
            .set(ExecutorInstallStatusState::Loading(previous));
        inner.integrations.pending_executor_install_status_refresh = true;
        self.bump_ui_revision(&mut inner);
        true
    }

    pub fn drain_executor_install_status_refresh(&self) -> bool {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .integrations
                .pending_executor_install_status_refresh,
        )
    }

    pub fn publish_executor_install_status(
        &self,
        result: Result<ExecutorInstallStatusResult, String>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        let last_good = match &*inner.integrations.executor_install_status {
            ExecutorInstallStatusState::Loading(previous) => previous.clone(),
            ExecutorInstallStatusState::Ready(status) => Some(status.clone()),
            ExecutorInstallStatusState::Failed { last_good, .. } => last_good.clone(),
            ExecutorInstallStatusState::NotLoaded => None,
        };
        inner
            .integrations
            .executor_install_status
            .set(match result {
                Ok(status) => ExecutorInstallStatusState::Ready(status),
                Err(error) => ExecutorInstallStatusState::Failed { last_good, error },
            });
        self.bump_ui_revision(&mut inner);
    }
}

impl super::SharedApiState {
    pub fn request_launch_settings(&self, request: crate::agent_launch_settings::LaunchRequest) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.launch_requests.push(request);
        self.bump_ui_revision(&mut inner);
    }
    pub fn drain_launch_settings(&self) -> Vec<crate::agent_launch_settings::LaunchRequest> {
        std::mem::take(&mut self.inner.lock().unwrap().integrations.launch_requests)
    }
    pub fn publish_launch_settings(&self, result: crate::agent_launch_settings::LaunchResult) {
        let mut inner = self.inner.lock().unwrap();
        inner.integrations.launch_results.push(result);
        self.bump_ui_revision(&mut inner);
    }
}
