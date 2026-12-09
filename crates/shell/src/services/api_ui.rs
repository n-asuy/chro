use serde_json::{Map, Value};

use super::rt::sync::oneshot;
use super::{SharedApiState, UiFeedSnapshot, WriteFlush};

impl SharedApiState {
    pub fn publish_ui_state_envelope(&self, envelope: server_contract::UiStateEnvelope) {
        {
            let mut inner = self.inner.lock().unwrap();
            let database = Some((!envelope.database.is_empty()).then_some(envelope.database));
            if inner.ui.database != database {
                inner.ui.database = database;
                self.bump_ui_revision(&mut inner);
            }
        }
        self.publish_ui_state(envelope.ui_state);
        self.mark_launch("ui_state_received_ms");
    }

    pub fn ui_database(&self) -> Option<Option<String>> {
        self.inner.lock().unwrap().ui.database.clone()
    }

    pub fn publish_ui_state(&self, mut ui_state: Map<String, Value>) {
        crate::session_read_state::merge_shared(&mut ui_state);
        let mut inner = self.inner.lock().unwrap();
        // A GET/patch response can predate a native attach or a composer edit.
        for (key, value) in &inner.ui.pending_ui_writes {
            if value.is_null() {
                ui_state.remove(key);
            } else {
                ui_state.insert(key.clone(), value.clone());
            }
        }
        let mut changed = inner.ui.ui_state.as_ref() != Some(&ui_state);
        let scopes = inner
            .workspace
            .workspace_trees
            .keys()
            .chain(inner.workspace.attached_workspace_roots.keys())
            .copied()
            .collect::<std::collections::HashSet<_>>();
        for scope in scopes {
            let backend_protocol::WorkspaceScope::Project(project) = scope else {
                continue;
            };
            let roots = crate::files_state::load_attached_roots(
                ui_state.get(&crate::files_state::attached_roots_storage_key(project)),
            );
            if inner.workspace.attached_workspace_roots.get(&scope) == Some(&roots) {
                continue;
            }
            if let Some(crate::files_state::WorkspaceTreeState::Ready(tree)) =
                inner.workspace.workspace_trees.get_mut(&scope)
            {
                tree.set_attached_roots(&roots);
                inner.workspace.dirty_workspace_trees.insert(scope);
            }
            inner
                .workspace
                .attached_workspace_roots
                .insert(scope, roots);
            changed = true;
        }
        inner.ui.ui_state = Some(ui_state);
        if changed {
            self.bump_ui_revision(&mut inner);
        }
        drop(inner);
        self.mark_launch("ui_state_published_ms");
    }

    /// Record a shell-authored UI-state write: queue it for the debounced
    /// network patch and mirror it into the cached state so a later,
    /// unrelated feed revision cannot flash an older value back into the
    /// renderer.
    ///
    /// This must not revise the feed. The shell is both the author and, past
    /// one-time hydration, the only reader of `ui_state`; a revision bump
    /// here would make every composer keystroke (each one persists the
    /// draft) pay for a full snapshot clone and `apply_ui_feed` pass.
    pub fn set_ui_value(&self, key: String, value: Option<Value>) {
        if key == crate::session_read_state::STORAGE_KEY {
            if let Some(value) = &value {
                crate::session_read_state::publish_shared(value);
            }
        }
        let mut inner = self.inner.lock().unwrap();
        let wire_value = value.clone().unwrap_or(Value::Null);
        inner.ui.pending_ui_writes.insert(key.clone(), wire_value);

        if let Some(ui_state) = inner.ui.ui_state.as_mut() {
            match value {
                Some(value) => {
                    ui_state.insert(key, value);
                }
                None => {
                    ui_state.remove(&key);
                }
            }
        }
    }

    pub fn drain_ui_writes(&self) -> Map<String, Value> {
        std::mem::take(&mut self.inner.lock().unwrap().ui.pending_ui_writes)
    }

    pub fn requeue_ui_writes(&self, failed: Map<String, Value>) {
        let mut inner = self.inner.lock().unwrap();
        for (key, value) in failed {
            inner.ui.pending_ui_writes.entry(key).or_insert(value);
        }
    }

    pub fn request_ui_flush(&self) {
        self.ui_flush_notify.notify_one();
    }

    /// Ask the services to write what this window has queued, UI state and
    /// file operations alike, and learn when they have. The receiver resolves
    /// once a UI-state pass has run and every file operation queued so far
    /// has settled, so a closing window or a quitting app can wait for its
    /// edits to land.
    pub fn flush_writes(&self) -> oneshot::Receiver<()> {
        let (done, receiver) = oneshot::channel();
        {
            let mut inner = self.inner.lock().unwrap();
            let awaiting = inner.workspace.unsettled_workspace_file_operations.clone();
            inner.ui.write_flushes.push(WriteFlush {
                awaiting,
                ui_state_written: false,
                done,
            });
        }
        self.ui_flush_notify.notify_one();
        receiver
    }

    /// Record a finished UI-state pass, whether or not the patch succeeded.
    pub(super) fn ui_state_flushed(&self) {
        let mut inner = self.inner.lock().unwrap();
        for flush in &mut inner.ui.write_flushes {
            flush.ui_state_written = true;
        }
        resolve_write_flushes(&mut inner.ui.write_flushes);
    }

    /// Clone the UI feed only when its revision changed. This avoids cloning a
    /// full conversation on every timer tick while preserving main-thread UI
    /// ownership.
    pub fn ui_feed_if_newer(&self, last_revision: u64) -> Option<UiFeedSnapshot> {
        let mut inner = self.inner.lock().unwrap();
        if inner.ui.revision == last_revision {
            return None;
        }
        let task_promotions = std::mem::take(&mut inner.conversation.task_promotions);
        let ui_events = std::mem::take(&mut inner.core.ui_events);
        let hook_events = std::mem::take(&mut inner.core.hook_events);
        let prompt_dispatch_results =
            std::mem::take(&mut inner.conversation.prompt_dispatch_results);
        let approval_response_results =
            std::mem::take(&mut inner.conversation.approval_response_results);
        let session_queue_results = std::mem::take(&mut inner.conversation.session_queue_results);
        let task_title_results = std::mem::take(&mut inner.conversation.task_title_results);
        let task_fork_results = std::mem::take(&mut inner.conversation.task_fork_results);
        let composer_suggestion_results =
            std::mem::take(&mut inner.integrations.composer_suggestion_results);
        let skills_panel_results = std::mem::take(&mut inner.integrations.skills_panel_results);
        let gallery_results = std::mem::take(&mut inner.integrations.gallery_results);
        let gallery_video_thumbnail_results =
            std::mem::take(&mut inner.integrations.gallery_video_thumbnail_results);
        let mobile_results = std::mem::take(&mut inner.integrations.mobile_results);
        let mcp_config_results = std::mem::take(&mut inner.integrations.mcp_config_results);
        let mcp_save_results = std::mem::take(&mut inner.integrations.mcp_save_results);
        let mcp_status_results = std::mem::take(&mut inner.integrations.mcp_status_results);
        let pi_credentials_results = std::mem::take(&mut inner.integrations.pi_credentials_results);
        let pi_credential_mutation_results =
            std::mem::take(&mut inner.integrations.pi_credential_mutation_results);
        let merge_settings_results = std::mem::take(&mut inner.integrations.merge_settings_results);
        let merge_settings_save_results =
            std::mem::take(&mut inner.integrations.merge_settings_save_results);
        let worktree_diagnostics_results =
            std::mem::take(&mut inner.integrations.worktree_diagnostics_results);
        let worktree_cleanup_results =
            std::mem::take(&mut inner.integrations.worktree_cleanup_results);
        let feature_flags_results = std::mem::take(&mut inner.integrations.feature_flags_results);
        let project_branches_results =
            std::mem::take(&mut inner.integrations.project_branches_results);
        let image_upload_results = std::mem::take(&mut inner.integrations.image_upload_results);
        let review_action_results = std::mem::take(&mut inner.integrations.review_action_results);
        let project_open_results = std::mem::take(&mut inner.conversation.project_open_results);
        let general_chat_results = std::mem::take(&mut inner.conversation.general_chat_results);
        let editor_link_search_results =
            std::mem::take(&mut inner.workspace.editor_link_search_results);
        let cbase_query_results = std::mem::take(&mut inner.workspace.cbase_query_results);
        let cbase_persist_results = std::mem::take(&mut inner.workspace.cbase_persist_results);
        let cbase_property_mutation_results =
            std::mem::take(&mut inner.workspace.cbase_property_mutation_results);
        let cbase_invalidations = std::mem::take(&mut inner.workspace.cbase_invalidations);
        let open_document_invalidations =
            std::mem::take(&mut inner.workspace.open_document_invalidations);
        let cdp_browser_frames = std::mem::take(&mut inner.workspace.cdp_browser_frames)
            .into_values()
            .collect();
        let workspace_file_operation_results =
            std::mem::take(&mut inner.workspace.workspace_file_operation_results);
        let conversation_entries =
            std::mem::take(&mut inner.conversation.dirty_conversation_entries)
                .into_iter()
                .filter_map(|task_id| {
                    inner
                        .conversation
                        .conversation_entries
                        .get(&task_id)
                        .cloned()
                        .map(|value| (task_id, value))
                })
                .collect();
        let workspace_trees = std::mem::take(&mut inner.workspace.dirty_workspace_trees)
            .into_iter()
            .filter_map(|scope| {
                inner
                    .workspace
                    .workspace_trees
                    .get(&scope)
                    .cloned()
                    .map(|value| (scope, value))
            })
            .collect();
        let file_documents = std::mem::take(&mut inner.workspace.dirty_file_documents)
            .into_iter()
            .filter_map(|resource| {
                inner
                    .workspace
                    .file_documents
                    .get(&resource)
                    .cloned()
                    .map(|value| (resource, value))
            })
            .collect();
        let api_commands = std::mem::take(&mut inner.core.commands);
        Some(UiFeedSnapshot {
            revision: inner.ui.revision,
            api_commands,
            startup_metadata_received: self
                .launch_metrics
                .as_ref()
                .is_some_and(crate::metrics::LaunchMetrics::startup_metadata_received),
            backend_phase: inner.core.backend_phase.clone(),
            ui_events,
            hook_events,
            nav: inner.core.nav.clone(),
            projects: inner.core.projects.clone(),
            path_probes: inner.core.path_probes.snapshot(),
            tasks: inner.core.tasks.clone(),
            task_stream_epoch: inner.core.task_stream_epoch,
            session_checks: std::mem::take(&mut inner.core.session_checks),
            conversation_entries,
            conversation_streams: inner.conversation.conversation_streams.clone(),
            task_context_refs: inner.conversation.task_context_refs.clone(),
            task_references: inner.conversation.task_references.clone(),
            task_last_messages: inner.conversation.task_last_messages.clone(),
            approvals: inner.conversation.approvals.clone(),
            task_previews: inner.conversation.task_previews.clone(),
            task_session_previews: inner.conversation.task_session_previews.clone(),
            project_open_results,
            general_chat_results,
            task_promotions,
            prompt_dispatch_results,
            approval_response_results,
            session_queue_results,
            task_runs: inner.conversation.task_runs.clone(),
            streaming_run_ids: inner.conversation.streaming_run_ids.clone(),
            task_title_results,
            task_fork_results,
            composer_suggestion_results,
            skills_panel_results,
            gallery_results,
            gallery_video_thumbnail_results,
            mobile_results,
            mcp_config_results,
            mcp_save_results,
            mcp_status_results,
            pi_credentials_results,
            pi_credential_mutation_results,
            merge_settings_results,
            merge_settings_save_results,
            worktree_diagnostics_results,
            worktree_cleanup_results,
            feature_flags_results,
            project_branches_results,
            image_upload_results,
            image_metadata: inner.integrations.image_metadata.clone(),
            review_store: inner.integrations.review_store.clone(),
            review_action_results,
            executor_catalog: inner.integrations.executor_catalog.clone(),
            executor_profile_update: inner.integrations.executor_profile_update.clone(),
            task_executor_profiles: inner.integrations.task_executor_profiles.clone(),
            cli_status: inner.integrations.cli_status.clone(),
            launch_results: std::mem::take(&mut inner.integrations.launch_results),
            executor_install_status: inner.integrations.executor_install_status.clone(),
            appearance_config: inner.settings.appearance_config.clone(),
            editor_config: inner.settings.editor_config.clone(),
            preferences: inner.settings.preferences.clone(),
            notification_config: inner.settings.notification_config.clone(),
            cdp_browser_statuses: inner.workspace.cdp_browser_statuses.clone(),
            cdp_browser_frames,
            workspace_trees,
            file_documents,
            cbase_query_results,
            cbase_persist_results,
            cbase_property_mutation_results,
            cbase_invalidations,
            open_document_invalidations,
            project_searches: inner.workspace.project_searches.clone(),
            project_folder_suggestions: inner.workspace.project_folder_suggestions.clone(),
            editor_link_search_results,
            workspace_file_operation_results,
            workspace_file_operation_progress: inner
                .workspace
                .workspace_file_operation_progress
                .clone(),
            ui_state: inner.ui.ui_state.clone(),
        })
    }
}

/// Answer every flush whose writes have all landed, and forget callers that
/// stopped waiting.
pub(super) fn resolve_write_flushes(flushes: &mut Vec<WriteFlush>) {
    let (finished, waiting): (Vec<_>, Vec<_>) = std::mem::take(flushes)
        .into_iter()
        .filter(|flush| !flush.done.is_canceled())
        .partition(|flush| flush.ui_state_written && flush.awaiting.is_empty());
    *flushes = waiting;
    for flush in finished {
        let _ = flush.done.send(());
    }
}
