use serde_json::{Map, Value};

use super::rt::sync::oneshot;
use super::{
    AgentFeedDelta, ApiInner, SessionFeedDelta, SettingsFeedDelta, SharedApiState, UiFeedSnapshot,
    WorkspaceFeedDelta, WriteFailure, WriteFlush, WriteFlushResult, WriteReceipt,
};

impl SharedApiState {
    pub fn publish_ui_state_envelope(&self, envelope: server_contract::UiStateEnvelope) {
        let mut inner = self.inner.lock().unwrap();
        let database = Some((!envelope.database.is_empty()).then_some(envelope.database));
        let changed = inner.ui.database != database;
        inner.ui.database = database;
        inner.ui.known_revision = (!envelope.revision.is_empty()).then_some(envelope.revision);
        self.publish_ui_state_locked(&mut inner, envelope.ui_state, changed);
        drop(inner);
        self.mark_launch("ui_state_received_ms");
        self.mark_launch("ui_state_published_ms");
    }

    pub fn ui_database(&self) -> Option<Option<String>> {
        self.inner.lock().unwrap().ui.database.clone()
    }

    pub fn ui_state_known_revision(&self) -> Option<String> {
        self.inner.lock().unwrap().ui.known_revision.clone()
    }

    /// Takes the answer to this window's own write. Applied to the revision
    /// the window mirrors, the write leaves the backend holding exactly that
    /// state plus the patch, which the window already shows, so it only
    /// advances the revision and returns true. Otherwise another client
    /// wrote in between: the revision is forgotten and false asks the caller
    /// to read the document again.
    pub fn accept_ui_state_write(&self, write: &server_contract::UiStateWriteRevision) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let ui = &mut inner.ui;
        let same_database =
            ui.database.as_ref().and_then(Option::as_deref) == Some(&write.database);
        let applied =
            same_database && ui.known_revision.as_deref() == Some(&write.previous_revision);
        ui.known_revision = applied.then(|| write.revision.clone());
        applied
    }

    pub fn publish_ui_state(&self, ui_state: Map<String, Value>) {
        let mut inner = self.inner.lock().unwrap();
        self.publish_ui_state_locked(&mut inner, ui_state, false);
        drop(inner);
        self.mark_launch("ui_state_published_ms");
    }

    fn publish_ui_state_locked(
        &self,
        inner: &mut ApiInner,
        mut ui_state: Map<String, Value>,
        metadata_changed: bool,
    ) {
        crate::session_read_state::merge_shared(&mut ui_state);
        // A GET/patch response can predate a native attach or a composer edit.
        for (key, value) in &inner.ui.local_ui_writes {
            if value.is_null() {
                ui_state.remove(key);
            } else {
                ui_state.insert(key.clone(), value.clone());
            }
        }
        if let Some(held) = &inner.ui.ui_state {
            let changes = held
                .keys()
                .chain(ui_state.keys())
                .filter(|key| held.get(*key) != ui_state.get(*key))
                .cloned()
                .collect::<Vec<_>>();
            inner.ui.ui_state_changes.extend(changes);
        }
        let mut changed = metadata_changed || inner.ui.ui_state.as_ref() != Some(&ui_state);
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
            self.bump_ui_revision(inner);
        }
    }

    /// Record a shell-authored UI-state write: queue it for the debounced
    /// network patch and mirror it into the cached state so a later,
    /// unrelated feed revision cannot flash an older value back into the
    /// renderer.
    pub fn set_ui_value(&self, key: String, value: Option<Value>) {
        if key == crate::session_read_state::STORAGE_KEY {
            if let Some(value) = &value {
                crate::session_read_state::publish_shared(value);
            }
        }
        let mut inner = self.inner.lock().unwrap();
        let wire_value = value.clone().unwrap_or(Value::Null);
        inner.ui.write_revision += 1;
        let revision = inner.ui.write_revision;
        inner.ui.local_ui_revisions.insert(key.clone(), revision);
        inner
            .ui
            .local_ui_writes
            .insert(key.clone(), wire_value.clone());
        inner.ui.pending_ui_writes.insert(key.clone(), wire_value);

        let ui = &mut inner.ui;
        if let Some(ui_state) = ui.ui_state.as_mut() {
            ui.ui_state_changes.insert(key.clone());
            match value {
                Some(value) => {
                    ui_state.insert(key, value);
                }
                None => {
                    ui_state.remove(&key);
                }
            }
        }
        self.bump_ui_revision(&mut inner);
    }

    pub fn ui_value(&self, key: &str) -> Option<Value> {
        let inner = self.inner.lock().unwrap();
        if let Some(value) = inner.ui.local_ui_writes.get(key) {
            return (!value.is_null()).then(|| value.clone());
        }
        inner.ui.ui_state.as_ref()?.get(key).cloned()
    }

    pub fn ui_state_snapshot(&self) -> Option<Map<String, Value>> {
        self.inner.lock().unwrap().ui.ui_state.clone()
    }

    pub fn ui_write_revision(&self) -> u64 {
        self.inner.lock().unwrap().ui.write_revision
    }

    pub fn ui_write_error(&self) -> Option<WriteFailure> {
        self.inner.lock().unwrap().ui.write_error.clone()
    }

    pub fn has_pending_ui_writes(&self) -> bool {
        !self.inner.lock().unwrap().ui.pending_ui_writes.is_empty()
    }

    pub(super) fn take_ui_write_batch(&self) -> (u64, Map<String, Value>) {
        let mut inner = self.inner.lock().unwrap();
        (
            inner.ui.write_revision,
            std::mem::take(&mut inner.ui.pending_ui_writes),
        )
    }

    pub(super) fn commit_ui_writes(&self, revision: u64, patch: &Map<String, Value>) {
        let mut inner = self.inner.lock().unwrap();
        for key in patch.keys() {
            if inner
                .ui
                .local_ui_revisions
                .get(key)
                .is_some_and(|local| *local <= revision)
            {
                inner.ui.local_ui_writes.remove(key);
                inner.ui.local_ui_revisions.remove(key);
            }
        }
    }

    pub(super) fn requeue_ui_writes(&self, failed: Map<String, Value>) {
        let mut inner = self.inner.lock().unwrap();
        for (key, value) in failed {
            inner.ui.pending_ui_writes.entry(key).or_insert(value);
        }
    }

    pub fn request_ui_flush(&self) {
        self.ui_flush_notify.notify_one();
        self.command_flush_notify.notify_one();
    }

    /// Flush exactly the edits, document saves and file operations queued at
    /// this revision. A document is flushed once the revision asked of it is
    /// on disk, including a follow-up write a newer edit asked for while an
    /// older one was out. Failed attempts resolve as errors; the independent
    /// writer keeps UI edits for retry after the caller and window have gone
    /// away.
    pub fn flush_writes(&self) -> oneshot::Receiver<WriteFlushResult> {
        let (done, receiver) = oneshot::channel();
        {
            let mut inner = self.inner.lock().unwrap();
            let awaiting = inner.workspace.unsettled_workspace_file_operations.clone();
            let documents = inner
                .workspace
                .unsettled_documents
                .iter()
                .map(|(resource, document)| {
                    let state = document.lock();
                    let revision = state.requested().unwrap_or(state.buffer.revision());
                    (resource.clone(), revision)
                })
                .collect();
            let revision = inner.ui.write_revision;
            let ui_state_result = (inner.ui.persisted_revision >= revision).then_some(Ok(()));
            inner.ui.write_flushes.push(WriteFlush {
                awaiting,
                documents,
                revision,
                ui_state_result,
                errors: Vec::new(),
                done,
            });
            resolve_write_flushes(&mut inner.ui.write_flushes);
        }
        self.ui_flush_notify.notify_one();
        self.command_flush_notify.notify_one();
        receiver
    }

    pub(super) fn ui_state_flushed(&self, revision: u64, result: Result<(), String>) {
        let mut inner = self.inner.lock().unwrap();
        if result.is_ok() {
            inner.ui.persisted_revision = inner.ui.persisted_revision.max(revision);
        }
        let error = result.as_ref().err().map(|error| WriteFailure {
            ui_revision: revision,
            errors: vec![error.clone()],
        });
        let changed = inner.ui.write_error != error;
        inner.ui.write_error = error;
        for flush in &mut inner.ui.write_flushes {
            if flush.revision <= revision && flush.ui_state_result.is_none() {
                flush.ui_state_result = Some(result.clone());
            }
        }
        resolve_write_flushes(&mut inner.ui.write_flushes);
        if changed {
            self.bump_ui_revision(&mut inner);
        }
    }

    /// Drains what changed since `last_revision` into a feed. Taking a feed
    /// consumes its deltas, so only the window's [`UiFeedReceiver`] calls it.
    fn take_ui_feed(&self, last_revision: u64) -> Option<UiFeedSnapshot> {
        let mut inner = self.inner.lock().unwrap();
        if inner.ui.revision == last_revision {
            return None;
        }
        let task_promotions = std::mem::take(&mut inner.conversation.task_promotions);
        let ui_events = std::mem::take(&mut inner.core.ui_events);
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
        let workspace_file_operation_results =
            std::mem::take(&mut inner.workspace.workspace_file_operation_results);
        let document_write_results = std::mem::take(&mut inner.workspace.document_write_results);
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
        let trees = std::mem::take(&mut inner.workspace.dirty_workspace_trees)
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
        let ui = &mut inner.ui;
        let ui_state = ui.ui_state.as_ref().and_then(|state| {
            let changes = std::mem::take(&mut ui.ui_state_changes);
            if std::mem::replace(&mut ui.ui_state_sent, true) {
                (!changes.is_empty()).then(|| {
                    changes
                        .into_iter()
                        .map(|key| {
                            let value = state.get(&key).cloned();
                            (key, value)
                        })
                        .collect()
                })
            } else {
                Some(
                    state
                        .iter()
                        .map(|(key, value)| (key.clone(), Some(value.clone())))
                        .collect(),
                )
            }
        });
        Some(UiFeedSnapshot {
            revision: inner.ui.revision,
            api_commands,
            startup_metadata_received: self
                .launch_metrics
                .as_ref()
                .is_some_and(crate::metrics::LaunchMetrics::startup_metadata_received),
            backend_phase: inner.core.backend_phase.take_change(),
            ui_events,
            session: SessionFeedDelta {
                relative_times: std::mem::take(&mut inner.core.relative_times_elapsed),
                projects: inner.core.projects.take_change(),
                tasks: inner.core.tasks.take_change(),
                path_probes: inner.core.path_probes.take_changes(),
                task_runs: inner.conversation.task_runs.take_changes(),
                streaming_run_ids: inner.conversation.streaming_run_ids.take_changes(),
                approvals: inner.conversation.approvals.take_changes(),
                task_previews: inner.conversation.task_previews.take_changes(),
                task_session_previews: inner.conversation.task_session_previews.take_changes(),
                task_context_refs: inner.conversation.task_context_refs.take_changes(),
                task_references: inner.conversation.task_references.take_changes(),
                task_last_messages: inner.conversation.task_last_messages.take_changes(),
                task_executor_profiles: inner.integrations.task_executor_profiles.take_changes(),
            },
            task_stream_epoch: inner.core.task_stream_epoch,
            session_checks: std::mem::take(&mut inner.core.session_checks),
            conversation_entries,
            conversation_streams: inner.conversation.conversation_streams.take_changes(),
            forgotten_tasks: std::mem::take(&mut inner.conversation.forgotten_tasks),
            project_open_results,
            general_chat_results,
            task_promotions,
            prompt_dispatch_results,
            approval_response_results,
            session_queue_results,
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
            image_metadata: inner.integrations.image_metadata.take_changes(),
            workspace: WorkspaceFeedDelta {
                trees,
                reviews: inner.integrations.review_store.take_changes(),
                project_searches: inner.workspace.project_searches.take_changes(),
                project_folder_suggestions: inner
                    .workspace
                    .project_folder_suggestions
                    .take_changes(),
                file_operation_progress: inner
                    .workspace
                    .workspace_file_operation_progress
                    .take_changes(),
            },
            review_action_results,
            agents: AgentFeedDelta {
                executor_catalog: inner.integrations.executor_catalog.take_change(),
                executor_profile_update: inner.integrations.executor_profile_update.take_change(),
                cli_status: inner.integrations.cli_status.take_change(),
                executor_install_status: inner.integrations.executor_install_status.take_change(),
            },
            launch_results: std::mem::take(&mut inner.integrations.launch_results),
            settings: SettingsFeedDelta {
                appearance_config: inner.settings.appearance_config.take_change(),
                editor_config: inner.settings.editor_config.take_change(),
                preferences: inner.settings.preferences.take_change(),
                notification_config: inner.settings.notification_config.take_change(),
            },
            file_documents,
            cbase_query_results,
            cbase_persist_results,
            cbase_property_mutation_results,
            cbase_invalidations,
            open_document_invalidations,
            editor_link_search_results,
            workspace_file_operation_results,
            document_write_results,
            ui_state,
        })
    }
}

/// The one reader of a window's feed. Every feed carries only what changed
/// since the previous one and taking it drains those changes, so a second
/// reader would silently steal them from the window. The receiver is created
/// together with its [`SharedApiState`] and cannot be cloned; the window that
/// applies the feed owns it.
pub struct UiFeedReceiver {
    api: SharedApiState,
    revision: u64,
}

impl UiFeedReceiver {
    pub(super) fn new(api: SharedApiState) -> Self {
        Self { api, revision: 0 }
    }

    /// The revision of the last feed taken.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Takes what changed since the last feed, if anything did.
    pub fn take(&mut self) -> Option<UiFeedSnapshot> {
        let feed = self.api.take_ui_feed(self.revision)?;
        self.revision = feed.revision;
        Some(feed)
    }
}

// Fails to compile once `UiFeedReceiver` implements `Clone`: the item below
// then has two candidate impls and its type cannot be inferred.
const _: fn() = || {
    trait AmbiguousIfClone<Marker> {
        fn item() {}
    }
    impl<T> AmbiguousIfClone<()> for T {}
    struct Cloneable;
    impl<T: Clone> AmbiguousIfClone<Cloneable> for T {}
    <UiFeedReceiver as AmbiguousIfClone<_>>::item();
};

/// Answer every flush whose writes have all landed, and forget callers that
/// stopped waiting.
pub(super) fn resolve_write_flushes(flushes: &mut Vec<WriteFlush>) {
    let (finished, waiting): (Vec<_>, Vec<_>) = std::mem::take(flushes)
        .into_iter()
        .filter(|flush| !flush.done.is_canceled())
        .partition(|flush| {
            flush.ui_state_result.is_some()
                && flush.awaiting.is_empty()
                && flush.documents.is_empty()
        });
    *flushes = waiting;
    for mut flush in finished {
        if let Some(Err(error)) = flush.ui_state_result {
            flush.errors.push(error);
        }
        let result = if flush.errors.is_empty() {
            Ok(WriteReceipt {
                ui_revision: flush.revision,
            })
        } else {
            Err(WriteFailure {
                ui_revision: flush.revision,
                errors: flush.errors,
            })
        };
        let _ = flush.done.send(result);
    }
}
