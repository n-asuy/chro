//! Settings loading, validation, and mutation state.

use super::*;

impl ChroShell {
    pub(super) fn skills_workspace_path(&self, cx: &App) -> Option<String> {
        self.workspace
            .active_project()
            .map(|project| {
                self.sessions
                    .read(cx)
                    .project_paths()
                    .resolved_path(&project.root)
            })
            .filter(|path| !path.trim().is_empty())
    }

    pub(super) fn ensure_skills_panel_loaded(&mut self, force: bool, cx: &App) {
        let workspace_path = self.skills_workspace_path(cx);
        let workspace_changed = self.skills_panel.workspace_path != workspace_path;
        let should_load = force
            || workspace_changed
            || matches!(self.skills_panel.load, SkillsPanelLoadState::NotLoaded);
        if !should_load || matches!(self.skills_panel.load, SkillsPanelLoadState::Loading) && !force
        {
            return;
        }
        self.skills_panel.generation = self.skills_panel.generation.wrapping_add(1);
        self.skills_panel.workspace_path = workspace_path.clone();
        self.skills_panel.load = SkillsPanelLoadState::Loading;
        self.api.request_skills_panel(SkillsPanelRequest {
            generation: self.skills_panel.generation,
            workspace_path,
        });
    }

    pub(super) fn apply_skills_panel_result(&mut self, result: SkillsPanelResult) {
        if result.generation != self.skills_panel.generation
            || result.workspace_path != self.skills_panel.workspace_path
        {
            return;
        }
        self.skills_panel.load = match result.result {
            Ok(skills) => SkillsPanelLoadState::Ready(skills),
            Err(error) => SkillsPanelLoadState::Failed(error),
        };
    }

    pub(super) fn ensure_mcp_loaded(&mut self, force: bool, cx: &mut Context<Self>) {
        if !self.settings_state.mcp_panel.target_selected {
            let Some(profile) = self.agents.read(cx).global_executor_profile() else {
                return;
            };
            let target = profile.executor;
            if super::settings::MCP_TARGET_EXECUTORS.contains(&target)
                && self.settings_state.mcp_panel.target != target
            {
                self.settings_state.mcp_panel.target = target;
                self.settings_state.mcp_panel.load = McpConfigLoadState::NotLoaded;
                self.settings_state.mcp_panel.dirty = false;
            }
        }
        if self.settings_state.mcp_panel.target == BaseCodingAgent::Pi {
            return;
        }
        if !force
            && !matches!(
                self.settings_state.mcp_panel.load,
                McpConfigLoadState::NotLoaded | McpConfigLoadState::Failed(_)
            )
        {
            return;
        }
        self.settings_state.mcp_panel.generation =
            self.settings_state.mcp_panel.generation.wrapping_add(1);
        self.settings_state.mcp_panel.load = McpConfigLoadState::Loading;
        self.settings_state.mcp_panel.validation_error = None;
        self.settings_state.mcp_panel.parse_warning = None;
        self.settings_state.mcp_panel.save = McpSaveState::Idle;
        self.settings_state.mcp_panel.connection = McpConnectionState::NotChecked;
        self.settings_state
            .mcp_editor
            .update(cx, |input, cx| input.set_disabled(true, cx));
        self.api.request_mcp_config(McpConfigRequest {
            generation: self.settings_state.mcp_panel.generation,
            executor: self.settings_state.mcp_panel.target,
        });
        cx.notify();
    }

    pub(super) fn select_mcp_target(&mut self, target: BaseCodingAgent, cx: &mut Context<Self>) {
        self.settings_state.settings_menu_open = None;
        self.settings_state.mcp_panel.target_selected = true;
        if self.settings_state.mcp_panel.target == target {
            cx.notify();
            return;
        }
        self.settings_state.mcp_panel.target = target;
        self.settings_state.mcp_panel.load = McpConfigLoadState::NotLoaded;
        self.settings_state.mcp_panel.initial_content = "{}".into();
        self.settings_state.mcp_panel.dirty = false;
        self.ensure_mcp_loaded(true, cx);
    }

    pub(super) fn select_default_executor(
        &mut self,
        executor: BaseCodingAgent,
        cx: &mut Context<Self>,
    ) {
        self.settings_state.settings_menu_open = None;
        if self.agents.read(cx).global_executor_profile().is_none()
            || matches!(
                self.agents.read(cx).profile_update(),
                ExecutorProfileUpdateState::Saving
            )
        {
            return;
        }
        if self
            .agents
            .read(cx)
            .global_executor_profile()
            .map(|profile| profile.executor)
            == Some(executor)
        {
            cx.notify();
            return;
        }
        if self.api.request_executor_profile_update(
            backend_protocol::UpdateExecutorProfileRequest {
                executor: Some(executor),
                variant: Some(None),
                ..Default::default()
            },
        ) {
            self.persist_onboarding_value(
                crate::onboarding::SELECTED_EXECUTOR_KEY,
                Some(serde_json::Value::String(executor.to_string())),
            );
            cx.notify();
        }
    }

    pub(super) fn on_mcp_editor_change(&mut self, content: &str, cx: &mut Context<Self>) {
        self.settings_state.mcp_panel.dirty =
            content != self.settings_state.mcp_panel.initial_content;
        self.settings_state.mcp_panel.parse_warning = None;
        self.settings_state.mcp_panel.validation_error = match &self.settings_state.mcp_panel.load {
            McpConfigLoadState::Ready(response) => {
                crate::mcp_settings::extract_servers(&response.mcp_config, content)
                    .err()
                    .map(|error| {
                        crate::mcp_settings::localized_validation_error(&error, self.locale())
                    })
            }
            McpConfigLoadState::NotLoaded
            | McpConfigLoadState::Loading
            | McpConfigLoadState::Failed(_) => None,
        };
        if !matches!(self.settings_state.mcp_panel.save, McpSaveState::Saving) {
            self.settings_state.mcp_panel.save = McpSaveState::Idle;
        }
        cx.notify();
    }

    pub(super) fn save_mcp_config(&mut self, cx: &mut Context<Self>) {
        if matches!(self.settings_state.mcp_panel.save, McpSaveState::Saving) {
            return;
        }
        let McpConfigLoadState::Ready(response) = &self.settings_state.mcp_panel.load else {
            return;
        };
        let content = self
            .settings_state
            .mcp_editor
            .read(cx)
            .content()
            .to_string();
        let servers = match crate::mcp_settings::extract_servers(&response.mcp_config, &content) {
            Ok(servers) => servers,
            Err(error) => {
                self.settings_state.mcp_panel.validation_error = Some(
                    crate::mcp_settings::localized_validation_error(&error, self.locale()),
                );
                cx.notify();
                return;
            }
        };
        self.settings_state.mcp_panel.validation_error = None;
        self.settings_state.mcp_panel.save = McpSaveState::Saving;
        self.api.request_mcp_save(McpSaveRequest {
            generation: self.settings_state.mcp_panel.generation,
            executor: self.settings_state.mcp_panel.target,
            servers,
        });
        cx.notify();
    }

    pub(super) fn check_mcp_status(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.settings_state.mcp_panel.connection,
            McpConnectionState::Loading
        ) {
            return;
        }
        self.settings_state.mcp_panel.connection = McpConnectionState::Loading;
        self.api.request_mcp_status(McpStatusRequest {
            generation: self.settings_state.mcp_panel.generation,
            executor: self.settings_state.mcp_panel.target,
        });
        cx.notify();
    }

    pub(super) fn apply_mcp_config_result(
        &mut self,
        result: McpConfigResult,
        cx: &mut Context<Self>,
    ) {
        if result.generation != self.settings_state.mcp_panel.generation
            || result.executor != self.settings_state.mcp_panel.target
        {
            return;
        }
        match result.result {
            Ok(response) => match crate::mcp_settings::document_for(&response) {
                Ok(content) => {
                    self.settings_state.mcp_panel.initial_content = content.clone();
                    self.settings_state.mcp_panel.dirty = false;
                    let parse_error = response
                        .parse_error
                        .as_ref()
                        .map(|detail| format!("{}: {detail}", self.text(T::McpJsonParseFailure)));
                    self.settings_state.mcp_panel.validation_error = parse_error.clone();
                    self.settings_state.mcp_panel.parse_warning = parse_error;
                    self.settings_state.mcp_panel.save = McpSaveState::Idle;
                    self.settings_state.mcp_panel.load =
                        McpConfigLoadState::Ready(Box::new(response));
                    self.settings_state.mcp_editor.update(cx, |input, cx| {
                        input.set_content(content, cx);
                        input.set_disabled(false, cx);
                    });
                }
                Err(error) => {
                    self.settings_state.mcp_panel.load =
                        McpConfigLoadState::Failed(error.to_string());
                    self.settings_state
                        .mcp_editor
                        .update(cx, |input, cx| input.set_disabled(true, cx));
                }
            },
            Err(error) => {
                self.settings_state.mcp_panel.load = McpConfigLoadState::Failed(error);
                self.settings_state
                    .mcp_editor
                    .update(cx, |input, cx| input.set_disabled(true, cx));
            }
        }
        cx.notify();
    }

    pub(super) fn apply_mcp_save_result(&mut self, result: McpSaveResult, cx: &mut Context<Self>) {
        if result.generation != self.settings_state.mcp_panel.generation
            || result.executor != self.settings_state.mcp_panel.target
        {
            return;
        }
        match result.result {
            Ok(saved) => match crate::mcp_settings::document_for_saved(&saved) {
                Ok(content) => {
                    self.settings_state.mcp_panel.load =
                        McpConfigLoadState::Ready(Box::new(backend_protocol::McpConfigResponse {
                            config_path: saved.config_path,
                            exists: true,
                            mcp_config: saved.mcp_config,
                            servers_count: saved.servers_count,
                            parse_error: None,
                            raw_content: None,
                        }));
                    self.settings_state.mcp_panel.initial_content = content.clone();
                    self.settings_state.mcp_panel.dirty = false;
                    self.settings_state.mcp_panel.validation_error = None;
                    self.settings_state.mcp_panel.parse_warning = None;
                    self.settings_state.mcp_panel.save = McpSaveState::Saved;
                    self.settings_state
                        .mcp_editor
                        .update(cx, |input, cx| input.set_content(content, cx));

                    let generation = self.settings_state.mcp_panel.generation;
                    let target = self.settings_state.mcp_panel.target;
                    cx.spawn(async move |shell, cx| {
                        cx.background_executor().timer(Duration::from_secs(2)).await;
                        let _ = shell.update(cx, |shell, cx| {
                            if shell.settings_state.mcp_panel.generation == generation
                                && shell.settings_state.mcp_panel.target == target
                                && matches!(
                                    shell.settings_state.mcp_panel.save,
                                    McpSaveState::Saved
                                )
                            {
                                shell.settings_state.mcp_panel.save = McpSaveState::Idle;
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }
                Err(error) => {
                    self.settings_state.mcp_panel.save = McpSaveState::Failed(error.to_string())
                }
            },
            Err(error) => self.settings_state.mcp_panel.save = McpSaveState::Failed(error),
        }
        cx.notify();
    }

    pub(super) fn apply_mcp_status_result(
        &mut self,
        result: McpStatusResult,
        cx: &mut Context<Self>,
    ) {
        if result.generation != self.settings_state.mcp_panel.generation
            || result.executor != self.settings_state.mcp_panel.target
        {
            return;
        }
        let checked_at = self.local_now().format("%Y-%m-%d %H:%M:%S").to_string();
        self.settings_state.mcp_panel.connection = match result.result {
            Ok(result) if result.ok => McpConnectionState::Ready { result, checked_at },
            Ok(result) => McpConnectionState::Failed {
                error: result
                    .message
                    .or(result.error)
                    .unwrap_or_else(|| "MCP connection check failed".into()),
                checked_at,
            },
            Err(error) => McpConnectionState::Failed { error, checked_at },
        };
        cx.notify();
    }

    pub(super) fn ensure_pi_credentials_loaded(&mut self, force: bool, cx: &mut Context<Self>) {
        if !force
            && !matches!(
                self.settings_state.pi_credentials_panel.load,
                PiCredentialsLoadState::NotLoaded | PiCredentialsLoadState::Failed(_)
            )
        {
            return;
        }
        self.settings_state.pi_credentials_panel.generation = self
            .settings_state
            .pi_credentials_panel
            .generation
            .wrapping_add(1);
        self.settings_state.pi_credentials_panel.load = PiCredentialsLoadState::Loading;
        if !matches!(
            self.settings_state.pi_credentials_panel.mutation,
            PiCredentialMutationState::Saving(_) | PiCredentialMutationState::Deleting(_)
        ) {
            self.settings_state.pi_credentials_panel.mutation = PiCredentialMutationState::Idle;
        }
        self.api.request_pi_credentials(PiCredentialsRequest {
            generation: self.settings_state.pi_credentials_panel.generation,
        });
        cx.notify();
    }

    pub(super) fn select_pi_credential_provider(
        &mut self,
        provider: String,
        cx: &mut Context<Self>,
    ) {
        self.settings_state.pi_credentials_panel.selected_provider = provider;
        if !matches!(
            self.settings_state.pi_credentials_panel.mutation,
            PiCredentialMutationState::Saving(_) | PiCredentialMutationState::Deleting(_)
        ) {
            self.settings_state.pi_credentials_panel.mutation = PiCredentialMutationState::Idle;
        }
        cx.notify();
    }

    pub(super) fn selected_pi_credential_provider(&self) -> String {
        if self.settings_state.pi_credentials_panel.selected_provider == "__custom__" {
            self.settings_state
                .pi_credentials_panel
                .custom_provider
                .trim()
                .to_owned()
        } else {
            self.settings_state
                .pi_credentials_panel
                .selected_provider
                .clone()
        }
    }

    pub(super) fn save_pi_api_key(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.settings_state.pi_credentials_panel.mutation,
            PiCredentialMutationState::Saving(_) | PiCredentialMutationState::Deleting(_)
        ) {
            return;
        }
        let provider = self.selected_pi_credential_provider();
        let key = self
            .settings_state
            .pi_api_key_input
            .read(cx)
            .content()
            .trim()
            .to_owned();
        if provider.is_empty() || key.is_empty() {
            self.settings_state.pi_credentials_panel.mutation =
                PiCredentialMutationState::Failed(self.text(T::PiProviderRequired).into());
            cx.notify();
            return;
        }
        self.settings_state.pi_credentials_panel.mutation =
            PiCredentialMutationState::Saving(provider.clone());
        self.api
            .request_pi_credential_mutation(PiCredentialMutationRequest::Set {
                generation: self.settings_state.pi_credentials_panel.generation,
                provider,
                key,
            });
        cx.notify();
    }

    pub(super) fn delete_pi_credential(&mut self, provider: String, cx: &mut Context<Self>) {
        if matches!(
            self.settings_state.pi_credentials_panel.mutation,
            PiCredentialMutationState::Saving(_) | PiCredentialMutationState::Deleting(_)
        ) {
            return;
        }
        self.settings_state.pi_credentials_panel.mutation =
            PiCredentialMutationState::Deleting(provider.clone());
        self.api
            .request_pi_credential_mutation(PiCredentialMutationRequest::Delete {
                generation: self.settings_state.pi_credentials_panel.generation,
                provider,
            });
        cx.notify();
    }

    pub(super) fn apply_pi_credentials_result(
        &mut self,
        result: PiCredentialsResult,
        cx: &mut Context<Self>,
    ) {
        if result.generation != self.settings_state.pi_credentials_panel.generation {
            return;
        }
        self.settings_state.pi_credentials_panel.load = match result.result {
            Ok(mut credentials) => {
                credentials.sort_by(|left, right| left.provider.cmp(&right.provider));
                PiCredentialsLoadState::Ready(credentials)
            }
            Err(error) => PiCredentialsLoadState::Failed(error),
        };
        cx.notify();
    }

    pub(super) fn apply_pi_credential_mutation_result(
        &mut self,
        result: PiCredentialMutationResult,
        cx: &mut Context<Self>,
    ) {
        if result.generation != self.settings_state.pi_credentials_panel.generation {
            return;
        }
        match result.result {
            Ok(response) if response.ok => {
                if result.kind == PiCredentialMutationKind::Set {
                    self.settings_state
                        .pi_credentials_panel
                        .selected_provider
                        .clear();
                    self.settings_state
                        .pi_credentials_panel
                        .custom_provider
                        .clear();
                    self.settings_state
                        .pi_custom_provider_input
                        .update(cx, |input, cx| input.set_content("", cx));
                    self.settings_state
                        .pi_api_key_input
                        .update(cx, |input, cx| input.set_content("", cx));
                }
                self.settings_state.pi_credentials_panel.mutation = PiCredentialMutationState::Idle;
                self.settings_state.pi_credentials_panel.load = PiCredentialsLoadState::Loading;
                self.api.request_pi_credentials(PiCredentialsRequest {
                    generation: self.settings_state.pi_credentials_panel.generation,
                });
            }
            Ok(response) => {
                self.settings_state.pi_credentials_panel.mutation =
                    PiCredentialMutationState::Failed(
                        response
                            .message
                            .unwrap_or_else(|| self.text(T::PiApiKeySaveError).into()),
                    );
            }
            Err(error) => {
                self.settings_state.pi_credentials_panel.mutation =
                    PiCredentialMutationState::Failed(error);
            }
        }
        cx.notify();
    }

    pub(super) fn ensure_merge_settings_loaded(&mut self, force: bool, cx: &mut Context<Self>) {
        if !force
            && !matches!(
                self.settings_state.merge_settings_panel.load,
                MergeSettingsLoadState::NotLoaded | MergeSettingsLoadState::Failed(_)
            )
        {
            return;
        }
        self.settings_state.merge_settings_panel.generation = self
            .settings_state
            .merge_settings_panel
            .generation
            .wrapping_add(1);
        self.settings_state.merge_settings_panel.load = MergeSettingsLoadState::Loading;
        self.settings_state.merge_settings_panel.save = MergeSettingsSaveState::Idle;
        self.settings_state
            .merge_commit_template_input
            .update(cx, |input, cx| input.set_disabled(true, cx));
        self.api.request_merge_settings(MergeSettingsRequest {
            generation: self.settings_state.merge_settings_panel.generation,
        });
        cx.notify();
    }

    pub(super) fn save_merge_settings(&mut self, cx: &mut Context<Self>) {
        if !matches!(
            self.settings_state.merge_settings_panel.load,
            MergeSettingsLoadState::Ready(_)
        ) || matches!(
            self.settings_state.merge_settings_panel.save,
            MergeSettingsSaveState::Saving
        ) {
            return;
        }
        let template = self
            .settings_state
            .merge_commit_template_input
            .read(cx)
            .content()
            .trim()
            .to_owned();
        let merge_commit_template =
            if template.is_empty() || template == DEFAULT_MERGE_COMMIT_TEMPLATE {
                None
            } else {
                Some(template)
            };
        self.settings_state.merge_settings_panel.save = MergeSettingsSaveState::Saving;
        self.api
            .request_merge_settings_save(MergeSettingsSaveRequest {
                generation: self.settings_state.merge_settings_panel.generation,
                merge_commit_template,
            });
        cx.notify();
    }

    pub(super) fn reset_merge_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_state
            .merge_commit_template_input
            .update(cx, |input, cx| {
                input.set_content(DEFAULT_MERGE_COMMIT_TEMPLATE, cx)
            });
        self.settings_state.merge_settings_panel.dirty =
            self.settings_state.merge_settings_panel.initial_template
                != DEFAULT_MERGE_COMMIT_TEMPLATE;
        self.save_merge_settings(cx);
    }

    pub(super) fn apply_merge_settings_result(
        &mut self,
        result: MergeSettingsResult,
        cx: &mut Context<Self>,
    ) {
        if result.generation != self.settings_state.merge_settings_panel.generation {
            return;
        }
        match result.result {
            Ok(settings) => {
                self.settings_state.merge_settings_panel.initial_template =
                    settings.merge_commit_template.clone();
                self.settings_state.merge_settings_panel.dirty = false;
                self.settings_state.merge_settings_panel.save = MergeSettingsSaveState::Idle;
                self.settings_state.merge_settings_panel.load = MergeSettingsLoadState::Ready(());
                self.settings_state
                    .merge_commit_template_input
                    .update(cx, |input, cx| {
                        input.set_content(settings.merge_commit_template, cx);
                        input.set_disabled(false, cx);
                    });
            }
            Err(error) => {
                self.settings_state.merge_settings_panel.load =
                    MergeSettingsLoadState::Failed(error);
                self.settings_state
                    .merge_commit_template_input
                    .update(cx, |input, cx| input.set_disabled(true, cx));
            }
        }
        cx.notify();
    }

    pub(super) fn apply_merge_settings_save_result(
        &mut self,
        result: MergeSettingsSaveResult,
        cx: &mut Context<Self>,
    ) {
        if result.generation != self.settings_state.merge_settings_panel.generation {
            return;
        }
        match result.result {
            Ok(settings) => {
                self.settings_state.merge_settings_panel.initial_template =
                    settings.merge_commit_template.clone();
                self.settings_state.merge_settings_panel.dirty = false;
                self.settings_state.merge_settings_panel.save = MergeSettingsSaveState::Saved;
                self.settings_state
                    .merge_commit_template_input
                    .update(cx, |input, cx| {
                        input.set_content(settings.merge_commit_template, cx)
                    });
                let generation = self.settings_state.merge_settings_panel.generation;
                cx.spawn(async move |shell, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(1500))
                        .await;
                    let _ = shell.update(cx, |shell, cx| {
                        if shell.settings_state.merge_settings_panel.generation == generation
                            && matches!(
                                shell.settings_state.merge_settings_panel.save,
                                MergeSettingsSaveState::Saved
                            )
                        {
                            shell.settings_state.merge_settings_panel.save =
                                MergeSettingsSaveState::Idle;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            Err(error) => {
                self.settings_state.merge_settings_panel.save =
                    MergeSettingsSaveState::Failed(error);
            }
        }
        cx.notify();
    }

    pub(super) fn ensure_worktree_diagnostics_loaded(
        &mut self,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        if !force
            && !matches!(
                self.settings_state.worktree_diagnostics_panel.load,
                WorktreeDiagnosticsLoadState::NotLoaded | WorktreeDiagnosticsLoadState::Failed(_)
            )
        {
            return;
        }
        self.settings_state.worktree_diagnostics_panel.generation = self
            .settings_state
            .worktree_diagnostics_panel
            .generation
            .wrapping_add(1);
        if matches!(
            self.settings_state.worktree_diagnostics_panel.cleanup,
            WorktreeCleanupState::Failed(_)
        ) {
            self.settings_state.worktree_diagnostics_panel.cleanup = WorktreeCleanupState::Idle;
        }
        // Collapsing the list clamps the outer settings scroll offset, so
        // keep the previous rows until the new directory listing arrives.
        let panel = &mut self.settings_state.worktree_diagnostics_panel;
        if let WorktreeDiagnosticsLoadState::Ready(payload) = &mut panel.load {
            payload.sizes = crate::services::WorktreeSizesState::Loading;
        } else {
            panel.load = WorktreeDiagnosticsLoadState::Loading;
        }
        self.api
            .request_worktree_diagnostics(WorktreeDiagnosticsRequest {
                generation: self.settings_state.worktree_diagnostics_panel.generation,
            });
        cx.notify();
    }

    pub(super) fn toggle_worktree_cleanup_path(&mut self, path: String, cx: &mut Context<Self>) {
        if !self
            .settings_state
            .worktree_diagnostics_panel
            .selected_paths
            .insert(path.clone())
        {
            self.settings_state
                .worktree_diagnostics_panel
                .selected_paths
                .remove(&path);
        }
        cx.notify();
    }

    pub(super) fn select_all_worktree_cleanup_paths(&mut self, cx: &mut Context<Self>) {
        let panel = &mut self.settings_state.worktree_diagnostics_panel;
        let visible = panel.visible_paths();
        if visible.is_empty() {
            return;
        }
        if panel.selected_visible_paths().len() == visible.len() {
            panel.selected_paths.clear();
        } else {
            panel.selected_paths = visible.into_iter().collect();
        }
        cx.notify();
    }

    pub(super) fn set_worktree_project_filter(
        &mut self,
        project: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let panel = &mut self.settings_state.worktree_diagnostics_panel;
        if panel.project_filter == project {
            return;
        }
        panel.project_filter = project;
        panel.drop_hidden_selections();
        cx.notify();
    }

    pub(super) fn toggle_worktree_finished_only(&mut self, cx: &mut Context<Self>) {
        let panel = &mut self.settings_state.worktree_diagnostics_panel;
        panel.finished_only = !panel.finished_only;
        panel.drop_hidden_selections();
        cx.notify();
    }

    pub(super) fn cleanup_worktrees(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        if matches!(
            self.settings_state.worktree_diagnostics_panel.cleanup,
            WorktreeCleanupState::Cleaning
        ) {
            return;
        }
        self.settings_state
            .worktree_diagnostics_panel
            .cleanup_generation = self
            .settings_state
            .worktree_diagnostics_panel
            .cleanup_generation
            .wrapping_add(1);
        self.settings_state.worktree_diagnostics_panel.cleanup = WorktreeCleanupState::Cleaning;
        self.api.request_worktree_cleanup(WorktreeCleanupRequest {
            generation: self.settings_state.worktree_diagnostics_panel.generation,
            paths: (!paths.is_empty()).then_some(paths),
        });
        cx.notify();
    }

    pub(super) fn confirm_worktree_cleanup(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        self.cleanup_worktrees(paths, cx);
    }

    pub(super) fn apply_worktree_diagnostics_result(
        &mut self,
        result: WorktreeDiagnosticsResult,
        cx: &mut Context<Self>,
    ) {
        if result.generation != self.settings_state.worktree_diagnostics_panel.generation {
            return;
        }
        self.settings_state.worktree_diagnostics_panel.load = match result.result {
            Ok(payload) => WorktreeDiagnosticsLoadState::Ready(payload),
            Err(error) => WorktreeDiagnosticsLoadState::Failed(error),
        };
        cx.notify();
    }

    pub(super) fn apply_worktree_cleanup_result(
        &mut self,
        result: WorktreeCleanupResult,
        cx: &mut Context<Self>,
    ) {
        if result.generation != self.settings_state.worktree_diagnostics_panel.generation {
            return;
        }
        match result.result {
            Ok(cleanup) => {
                let panel = &mut self.settings_state.worktree_diagnostics_panel;
                if let WorktreeDiagnosticsLoadState::Ready(payload) = &mut panel.load {
                    let deleted: std::collections::HashSet<_> =
                        cleanup.deleted_paths.iter().collect();
                    payload
                        .info
                        .entries
                        .retain(|entry| !deleted.contains(&entry.path));
                }
                panel.cleanup = WorktreeCleanupState::Succeeded(cleanup);
                panel.selected_paths.clear();
                self.ensure_worktree_diagnostics_loaded(true, cx);
                let generation = self
                    .settings_state
                    .worktree_diagnostics_panel
                    .cleanup_generation;
                cx.spawn(async move |shell, cx| {
                    cx.background_executor().timer(Duration::from_secs(3)).await;
                    let _ = shell.update(cx, |shell, cx| {
                        let panel = &mut shell.settings_state.worktree_diagnostics_panel;
                        if panel.cleanup_generation == generation
                            && matches!(panel.cleanup, WorktreeCleanupState::Succeeded(_))
                        {
                            panel.cleanup = WorktreeCleanupState::Idle;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            Err(error) => {
                self.settings_state.worktree_diagnostics_panel.cleanup =
                    WorktreeCleanupState::Failed(error);
            }
        }
        cx.notify();
    }

    pub(super) fn ensure_feature_flags_loaded(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.settings_state.feature_flags_panel.load.is_loading() {
            return;
        }
        if !force
            && !matches!(
                self.settings_state.feature_flags_panel.load,
                FeatureFlagsLoadState::NotLoaded | FeatureFlagsLoadState::Failed { .. }
            )
        {
            return;
        }
        let previous = self
            .settings_state
            .feature_flags_panel
            .load
            .registry()
            .to_vec();
        self.settings_state.feature_flags_panel.generation = self
            .settings_state
            .feature_flags_panel
            .generation
            .wrapping_add(1);
        self.settings_state.feature_flags_panel.load = FeatureFlagsLoadState::Loading(previous);
        self.api.request_feature_flags(FeatureFlagsRequest {
            generation: self.settings_state.feature_flags_panel.generation,
        });
        cx.notify();
    }

    pub(super) fn apply_feature_flags_result(
        &mut self,
        result: FeatureFlagsResult,
        cx: &mut Context<Self>,
    ) {
        if result.generation != self.settings_state.feature_flags_panel.generation {
            return;
        }
        let previous = self
            .settings_state
            .feature_flags_panel
            .load
            .registry()
            .to_vec();
        self.settings_state.feature_flags_panel.load = match result.result {
            Ok(registry) => FeatureFlagsLoadState::Ready(registry.flags),
            Err(error) => FeatureFlagsLoadState::Failed {
                last_good: previous,
                error,
            },
        };
        self.sync_edge(cx);
        cx.notify();
    }

    pub(super) fn feature_flag_enabled(&self, key: &str, resolved_value: bool) -> bool {
        if key == "cloud_sessions" {
            return self.cloud.access.allows_sessions(
                self.settings_state
                    .feature_flags_panel
                    .dev_overrides
                    .get(key)
                    .copied(),
                cfg!(debug_assertions),
            );
        }
        crate::settings_policy::effective_flag(
            self.beta.enabled(key, resolved_value),
            false,
            self.settings_state
                .feature_flags_panel
                .dev_overrides
                .get(key)
                .copied(),
            cfg!(debug_assertions),
        )
    }

    pub(super) fn set_feature_flag_override(
        &mut self,
        key: String,
        value: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        self.beta.set(&key, value.unwrap_or(true));
        if key == "edge_toolbar" {
            self.sync_edge(cx);
        }
        cx.refresh_windows();
        self.settings_state.feature_flags_panel.open_override_menu = None;
        if key == "session_references_popover" {
            let resolved = self
                .settings_state
                .feature_flags_panel
                .load
                .registry()
                .iter()
                .find(|flag| flag.key == key)
                .is_some_and(|flag| flag.enabled);
            if !self.feature_flag_enabled(&key, resolved) {
                self.references_popover = None;
            }
        }
        cx.notify();
    }

    pub(super) fn set_dev_flag_override(
        &mut self,
        key: String,
        value: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        if cfg!(debug_assertions) {
            match value {
                Some(value) => {
                    self.settings_state
                        .feature_flags_panel
                        .dev_overrides
                        .insert(key, value);
                }
                None => {
                    self.settings_state
                        .feature_flags_panel
                        .dev_overrides
                        .remove(&key);
                }
            }
            self.persist_onboarding_value(
                crate::settings_policy::DEV_FLAG_OVERRIDES_KEY,
                Some(
                    serde_json::to_value(&self.settings_state.feature_flags_panel.dev_overrides)
                        .expect("boolean flag map"),
                ),
            );
            cx.notify();
        }
    }

    pub(super) fn clear_dev_flag_overrides(&mut self, cx: &mut Context<Self>) {
        if cfg!(debug_assertions) {
            self.settings_state
                .feature_flags_panel
                .dev_overrides
                .clear();
            self.persist_onboarding_value(crate::settings_policy::DEV_FLAG_OVERRIDES_KEY, None);
            cx.notify();
        }
    }

    pub(super) fn clear_feature_flag_overrides(&mut self, cx: &mut Context<Self>) {
        self.beta.clear();
        self.sync_edge(cx);
        cx.refresh_windows();
        self.settings_state.feature_flags_panel.open_override_menu = None;
        cx.notify();
    }

    pub(super) fn set_skills_scope_filter(
        &mut self,
        scope: SkillsScopeFilter,
        cx: &mut Context<Self>,
    ) {
        self.skills_panel.scope = scope;
        cx.notify();
    }

    pub(super) fn set_skills_provider_filter(
        &mut self,
        provider: SkillsProviderFilter,
        cx: &mut Context<Self>,
    ) {
        self.skills_panel.provider = provider;
        cx.notify();
    }

    pub(super) fn open_skill_folder(&mut self, skill: &SkillSummary, cx: &mut Context<Self>) {
        self.open_in_application(
            skill.abs_dir.clone(),
            crate::open_in::OpenInAppId::FileManager,
            |shell, error, cx| {
                shell.show_toast(
                    format!("{}: {error}", shell.text(T::SkillsOpenError)),
                    true,
                    cx,
                )
            },
            cx,
        );
    }

    pub(super) fn select_skill(&mut self, skill: SkillSummary, cx: &mut Context<Self>) {
        let workspace_path = self.skills_panel.workspace_path.as_deref();
        let tree_path = skill_tree_path(&skill.abs_dir, workspace_path);
        let hidden = tree_path.as_deref().is_some_and(tree_path_contains_hidden);
        let hidden_visible = self
            .settings
            .read(cx)
            .preferences()
            .current()
            .is_some_and(|preferences| preferences.show_hidden_entries);
        let scope = self.active_workspace_scope(cx);
        if skill_is_workspace(&skill.source) && (!hidden || hidden_visible) {
            if let (Some(tree_path), Some(scope)) = (tree_path, scope) {
                self.pane_maximized = false;
                self.capture_panel_open = false;
                self.workspace
                    .chrome
                    .right_dock
                    .set_active_panel(Some(RightDockPanel::FileTree));
                self.ensure_active_workspace_tree(false, cx);
                self.reveal_file_tree_path(scope, &tree_path, cx);
                self.persist_workspace_ui();
                cx.notify();
                return;
            }
        }
        self.open_skill_folder(&skill, cx);
    }
}
