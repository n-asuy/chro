use std::collections::HashSet;
use std::sync::Arc;

use backend_protocol::{DisplayEntry, ProjectId, RunConversationState, RunId, TaskId, TaskSession};
use uuid::Uuid;

use super::{
    ApprovalResponseResult, ConversationStreamState, PendingApprovalResponse, ProjectOpenResult,
    PromptCancelRequest, PromptDispatchResult, QueuedPrompt, SessionQueueCommand,
    SessionQueueCommandResult, SharedApiState, TaskDraftsState, TaskPreview, TaskPreviewContent,
    TaskPreviewKey, TaskPreviewState, TaskPromotion, TaskReferencesState, TaskRunsState,
    TaskSessionPreviewState, INITIAL_CONVERSATION_HISTORY_RUN_COUNT,
};

impl SharedApiState {
    /// Queue a new task to be created on the backend (shell thread).
    pub fn enqueue_prompt(&self, prompt: QueuedPrompt) {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .pending_prompts
            .push(prompt);
    }

    /// Take queued prompts (services thread). Their destination is captured at
    /// submit time, so switching tabs before this drain cannot reroute text.
    pub fn drain_prompts(&self) -> Vec<QueuedPrompt> {
        std::mem::take(&mut self.inner.lock().unwrap().conversation.pending_prompts)
    }

    /// Request a stop for a tab. Before a task/run exists this records a
    /// creation-window intent; afterwards it queues the most precise endpoint
    /// available (run first, task fallback).
    pub fn request_prompt_cancel(&self, request: PromptCancelRequest) {
        let mut inner = self.inner.lock().unwrap();
        if request.task_id.is_none() && request.run_id.is_none() {
            if let Some((task_id, run_id)) = inner
                .conversation
                .resolved_prompt_runs
                .get(&request.origin_tab)
                .copied()
            {
                inner
                    .conversation
                    .pending_prompt_cancels
                    .retain(|pending| pending.origin_tab != request.origin_tab);
                inner
                    .conversation
                    .pending_prompt_cancels
                    .push(PromptCancelRequest {
                        origin_tab: request.origin_tab,
                        task_id: Some(task_id),
                        run_id: Some(run_id),
                    });
                return;
            }
            inner
                .conversation
                .prompt_cancel_intents
                .insert(request.origin_tab);
            return;
        }
        inner
            .conversation
            .pending_prompt_cancels
            .retain(|pending| pending.origin_tab != request.origin_tab);
        inner.conversation.pending_prompt_cancels.push(request);
    }

    pub fn drain_prompt_cancels(&self) -> Vec<PromptCancelRequest> {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .conversation
                .pending_prompt_cancels,
        )
    }

    pub(super) fn take_prompt_cancel_intent(&self, origin_tab: Option<Uuid>) -> bool {
        origin_tab.is_some_and(|origin_tab| {
            self.inner
                .lock()
                .unwrap()
                .conversation
                .prompt_cancel_intents
                .remove(&origin_tab)
        })
    }

    /// Atomically publish the run id for a local submission and close the
    /// create-window cancellation race. A later Stop can resolve the same run
    /// through `resolved_prompt_runs` even before the shell has consumed the
    /// accepted event.
    pub(super) fn resolve_prompt_run(
        &self,
        origin_tab: Option<Uuid>,
        task_id: TaskId,
        run_id: RunId,
    ) -> bool {
        let Some(origin_tab) = origin_tab else {
            return false;
        };
        let mut inner = self.inner.lock().unwrap();
        inner
            .conversation
            .resolved_prompt_runs
            .insert(origin_tab, (task_id, run_id));
        inner.conversation.prompt_cancel_intents.remove(&origin_tab)
    }

    pub(super) fn clear_resolved_prompt_run(&self, origin_tab: Option<Uuid>) {
        if let Some(origin_tab) = origin_tab {
            let mut inner = self.inner.lock().unwrap();
            inner.conversation.resolved_prompt_runs.remove(&origin_tab);
            inner.conversation.prompt_cancel_intents.remove(&origin_tab);
        }
    }

    pub fn publish_prompt_dispatch(&self, result: PromptDispatchResult) {
        let mut inner = self.inner.lock().unwrap();
        inner.conversation.prompt_dispatch_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    pub fn publish_task_runs_loading(&self, task_id: TaskId) {
        let mut inner = self.inner.lock().unwrap();
        let changed = match inner.conversation.task_runs.entry(task_id) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(TaskRunsState::default());
                true
            }
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                if entry.get().loading {
                    false
                } else {
                    entry.get_mut().loading = true;
                    true
                }
            }
        };
        if changed {
            self.bump_ui_revision(&mut inner);
        }
    }

    pub fn publish_task_runs(&self, task_id: TaskId, mut runs: Vec<backend_protocol::Run>) {
        runs.sort_by(|left, right| {
            right
                .created_at
                .cmp(&left.created_at)
                .then_with(|| right.id.cmp(&left.id))
        });
        let mut inner = self.inner.lock().unwrap();
        inner
            .conversation
            .resolved_prompt_runs
            .retain(|_, (resolved_task, run_id)| {
                *resolved_task != task_id
                    || runs.iter().all(|run| {
                        run.id != *run_id
                            || matches!(
                                run.status,
                                backend_protocol::RunStatus::Pending
                                    | backend_protocol::RunStatus::Running
                            )
                    })
            });
        let next = TaskRunsState {
            loading: false,
            runs: runs.into(),
        };
        let mut changed = false;
        if inner.conversation.task_runs.get(&task_id) != Some(&next) {
            inner.conversation.task_runs.insert(task_id, next);
            changed = true;
        }
        changed |= Self::rebuild_conversation_locked(&mut inner, task_id);
        if changed {
            self.bump_ui_revision(&mut inner);
        }
    }

    /// Mark a live log socket as the authoritative owner of this task's turn.
    /// This state deliberately lives outside the task-runs DB projection: a
    /// stale terminal patch must not remove Stop or the loading shimmer while
    /// the socket is still delivering entries.
    pub(super) fn publish_streaming_run(&self, task_id: TaskId, run_id: RunId) {
        let mut inner = self.inner.lock().unwrap();
        if inner.conversation.streaming_run_ids.get(&task_id) == Some(&run_id) {
            return;
        }
        inner.conversation.streaming_run_ids.insert(task_id, run_id);
        Self::rebuild_conversation_locked(&mut inner, task_id);
        self.bump_ui_revision(&mut inner);
    }

    /// Clear live ownership only when the socket being closed still owns it.
    /// An older follower finishing after a newer run started must not erase the
    /// newer run's Stop/shimmer state.
    pub(super) fn finish_streaming_run(&self, task_id: TaskId, run_id: RunId) {
        let mut inner = self.inner.lock().unwrap();
        if inner.conversation.streaming_run_ids.get(&task_id) != Some(&run_id) {
            return;
        }
        inner.conversation.streaming_run_ids.remove(&task_id);
        Self::rebuild_conversation_locked(&mut inner, task_id);
        self.bump_ui_revision(&mut inner);
    }

    /// Missing runs remain reachable through paging, including failed replays.
    pub fn conversation_history_progress(&self, task_id: TaskId) -> (usize, bool) {
        let inner = self.inner.lock().unwrap();
        let Some(state) = inner.conversation.task_runs.get(&task_id) else {
            return (0, true);
        };
        let active = inner.conversation.streaming_run_ids.get(&task_id);
        let historic = state.runs.iter().filter(|run| {
            Some(&run.id) != active
                && !matches!(
                    run.status,
                    backend_protocol::RunStatus::Running | backend_protocol::RunStatus::Pending
                )
        });
        let missing = historic
            .clone()
            .filter(|run| !inner.conversation.historic_runs_loaded.contains(&run.id))
            .count();
        let loading = state.loading
            || inner.conversation.pending_history_loads.contains(&task_id)
            || historic
                .clone()
                .any(|run| inner.conversation.historic_runs_loading.contains(&run.id));
        (missing, loading)
    }

    pub fn loaded_conversation_history_count(&self, task_id: TaskId) -> usize {
        let inner = self.inner.lock().unwrap();
        inner
            .conversation
            .task_runs
            .get(&task_id)
            .map_or(0, |state| {
                state
                    .runs
                    .iter()
                    .filter(|run| inner.conversation.historic_runs_loaded.contains(&run.id))
                    .count()
            })
    }

    pub fn conversation_history_initial_loading(&self, task_id: TaskId) -> bool {
        let inner = self.inner.lock().unwrap();
        let Some(state) = inner.conversation.task_runs.get(&task_id) else {
            return true;
        };
        let limit = inner
            .conversation
            .conversation_history_limits
            .get(&task_id)
            .copied()
            .unwrap_or(INITIAL_CONVERSATION_HISTORY_RUN_COUNT);
        state.loading
            || backend_protocol::unloaded_historic_runs(
                &state.runs,
                inner.conversation.streaming_run_ids.get(&task_id).copied(),
                &HashSet::new(),
                limit,
            )
            .iter()
            .any(|run| !inner.conversation.historic_runs_loaded.contains(&run.id))
    }

    pub(super) fn request_fork_history(&self, task_id: TaskId, anchor: Option<RunId>) {
        let mut inner = self.inner.lock().unwrap();
        inner
            .conversation
            .fork_history_anchors
            .entry(task_id)
            .or_default()
            .insert(anchor);
        inner.conversation.pending_history_loads.insert(task_id);
    }

    pub(super) fn is_fork_history_source(&self, task_id: TaskId) -> bool {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .fork_history_anchors
            .contains_key(&task_id)
    }

    pub(super) fn reserve_final_history_replay(&self, run_id: RunId) -> bool {
        let mut inner = self.inner.lock().unwrap();
        inner.conversation.historic_runs_loaded.remove(&run_id);
        inner.conversation.historic_runs_loading.insert(run_id)
    }

    /// Raise the desired historic window to an absolute run count. Multiple
    /// panes for one task therefore share the largest requested window instead
    /// of multiplying identical replay work.
    pub fn request_conversation_history_limit(&self, task_id: TaskId, requested_limit: usize) {
        if requested_limit == 0 {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        let limit = inner
            .conversation
            .conversation_history_limits
            .entry(task_id)
            .or_insert(INITIAL_CONVERSATION_HISTORY_RUN_COUNT);
        *limit = (*limit).max(requested_limit);
        inner.conversation.pending_history_loads.insert(task_id);
        self.bump_ui_revision(&mut inner);
    }

    pub(super) fn conversation_history_load_requests(&self) -> Vec<TaskId> {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .pending_history_loads
            .iter()
            .copied()
            .collect()
    }

    /// Reserve the not-yet-replayed runs inside the task's cumulative visible
    /// history window. Reservation is atomic so a task-runs update and a user
    /// paging click cannot start duplicate WebSocket replays.
    pub(super) fn reserve_conversation_history(
        &self,
        task_id: TaskId,
    ) -> Vec<backend_protocol::Run> {
        let mut inner = self.inner.lock().unwrap();
        let was_pending = inner.conversation.pending_history_loads.remove(&task_id);
        let limit = inner
            .conversation
            .conversation_history_limits
            .get(&task_id)
            .copied()
            .unwrap_or(INITIAL_CONVERSATION_HISTORY_RUN_COUNT);
        let runs = inner
            .conversation
            .task_runs
            .get(&task_id)
            .map(|state| state.runs.clone())
            .unwrap_or_default();
        let active_run_id = inner
            .conversation
            .streaming_run_ids
            .get(&task_id)
            .copied()
            .or_else(|| {
                runs.iter()
                    .filter(|run| {
                        matches!(
                            run.status,
                            backend_protocol::RunStatus::Pending
                                | backend_protocol::RunStatus::Running
                        )
                    })
                    .max_by_key(|run| run.created_at)
                    .map(|run| run.id)
            });
        let mut candidates =
            backend_protocol::unloaded_historic_runs(&runs, active_run_id, &HashSet::new(), limit);
        if let Some(anchors) = inner.conversation.fork_history_anchors.get(&task_id) {
            let mut ordered = runs.iter().collect::<Vec<_>>();
            ordered.sort_by_key(|run| run.created_at);
            for anchor in anchors {
                let end = match anchor {
                    Some(anchor) => ordered
                        .iter()
                        .position(|run| run.id == *anchor)
                        .map(|index| index + 1)
                        .unwrap_or(0),
                    None => ordered.len(),
                };
                for run in ordered[..end].iter().rev().take(5) {
                    if Some(run.id) != active_run_id
                        && !candidates.iter().any(|candidate| candidate.id == run.id)
                    {
                        candidates.push((*run).clone());
                    }
                }
            }
        }
        let selected = candidates
            .into_iter()
            .filter(|run| {
                !inner.conversation.historic_runs_loaded.contains(&run.id)
                    && !inner.conversation.historic_runs_loading.contains(&run.id)
            })
            .collect::<Vec<_>>();
        inner
            .conversation
            .historic_runs_loading
            .extend(selected.iter().map(|run| run.id));
        if was_pending || !selected.is_empty() {
            self.bump_ui_revision(&mut inner);
        }
        selected
    }

    #[cfg(test)]
    pub(super) fn finish_conversation_history_run(&self, run_id: RunId) {
        let mut inner = self.inner.lock().unwrap();
        inner.conversation.historic_runs_loading.remove(&run_id);
        inner.conversation.historic_runs_loaded.insert(run_id);
        self.bump_ui_revision(&mut inner);
    }

    /// Release a failed historic replay without marking it authoritative.
    /// The run remains eligible for the next automatic/manual history load.
    pub(super) fn fail_conversation_history_run(&self, run_id: RunId) {
        let mut inner = self.inner.lock().unwrap();
        inner.conversation.historic_runs_loading.remove(&run_id);
        self.bump_ui_revision(&mut inner);
    }

    /// Commit one authoritative replay. A genuinely empty replay may
    /// materialize an empty run (so its persisted prompt still renders), but
    /// it must never erase entries that the user already watched stream live.
    pub(super) fn publish_historic_run_conversation(
        &self,
        task_id: TaskId,
        run_id: RunId,
        created_at: chrono::DateTime<chrono::Utc>,
        entries: Vec<DisplayEntry>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        let preserve_live_entries = entries.is_empty()
            && inner
                .conversation
                .conversation_runs
                .get(&task_id)
                .and_then(|runs| runs.get(&run_id))
                .is_some_and(|run| !run.entries.is_empty());
        if !preserve_live_entries {
            let loading = inner.conversation.streaming_run_ids.get(&task_id) == Some(&run_id)
                || inner
                    .conversation
                    .task_runs
                    .get(&task_id)
                    .and_then(|state| state.runs.iter().find(|run| run.id == run_id))
                    .is_some_and(|run| {
                        matches!(
                            run.status,
                            backend_protocol::RunStatus::Pending
                                | backend_protocol::RunStatus::Running
                        )
                    });
            let next = RunConversationState {
                run_id,
                created_at,
                entries,
                loading,
            };
            let run_changed = inner
                .conversation
                .conversation_runs
                .entry(task_id)
                .or_default()
                .get(&run_id)
                != Some(&next);
            if run_changed {
                inner
                    .conversation
                    .conversation_runs
                    .entry(task_id)
                    .or_default()
                    .insert(run_id, next);
            }
            let flattened_changed = Self::rebuild_conversation_locked(&mut inner, task_id);
            if run_changed || flattened_changed {
                self.bump_ui_revision(&mut inner);
            }
        }
        inner.conversation.historic_runs_loading.remove(&run_id);
        inner.conversation.historic_runs_loaded.insert(run_id);
    }

    pub fn publish_task_promotion(&self, promotion: TaskPromotion) {
        let mut inner = self.inner.lock().unwrap();
        inner.conversation.task_promotions.push(promotion);
        self.bump_ui_revision(&mut inner);
    }

    pub fn publish_conversation_stream(&self, task_id: TaskId, state: ConversationStreamState) {
        let mut inner = self.inner.lock().unwrap();
        if inner.conversation.conversation_streams.get(&task_id) != Some(&state) {
            inner
                .conversation
                .conversation_streams
                .insert(task_id, state);
            self.bump_ui_revision(&mut inner);
        }
    }

    pub fn publish_run_conversation(
        &self,
        task_id: TaskId,
        run_id: RunId,
        created_at: chrono::DateTime<chrono::Utc>,
        entries: Vec<DisplayEntry>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        let loading = inner.conversation.streaming_run_ids.get(&task_id) == Some(&run_id)
            || inner
                .conversation
                .task_runs
                .get(&task_id)
                .and_then(|state| state.runs.iter().find(|run| run.id == run_id))
                .is_some_and(|run| {
                    matches!(
                        run.status,
                        backend_protocol::RunStatus::Pending | backend_protocol::RunStatus::Running
                    )
                });
        let next = RunConversationState {
            run_id,
            created_at,
            entries,
            loading,
        };
        let run_changed = inner
            .conversation
            .conversation_runs
            .entry(task_id)
            .or_default()
            .get(&run_id)
            != Some(&next);
        if run_changed {
            inner
                .conversation
                .conversation_runs
                .entry(task_id)
                .or_default()
                .insert(run_id, next);
        }
        let flattened_changed = Self::rebuild_conversation_locked(&mut inner, task_id);
        if run_changed || flattened_changed {
            self.bump_ui_revision(&mut inner);
        }
    }

    pub fn publish_task_sessions(&self, task_id: TaskId, sessions: Vec<TaskSession>) {
        let mut inner = self.inner.lock().unwrap();
        let sessions_changed = inner.conversation.task_sessions.get(&task_id) != Some(&sessions);
        if sessions_changed {
            inner.conversation.task_sessions.insert(task_id, sessions);
        }
        let flattened_changed = Self::rebuild_conversation_locked(&mut inner, task_id);
        if sessions_changed || flattened_changed {
            self.bump_ui_revision(&mut inner);
        }
    }

    /// Publish a session's queue in the order its messages become turns.
    pub fn publish_session_queue(
        &self,
        task_id: TaskId,
        mut items: Vec<backend_protocol::SessionQueueItem>,
    ) {
        items.sort_by(|left, right| {
            (left.seq, left.created_at, left.id).cmp(&(right.seq, right.created_at, right.id))
        });
        let mut inner = self.inner.lock().unwrap();
        if inner.conversation.session_queues.get(&task_id) == Some(&items) {
            return;
        }
        inner.conversation.session_queues.insert(task_id, items);
        self.bump_ui_revision(&mut inner);
    }

    pub fn session_queue(&self, task_id: TaskId) -> Vec<backend_protocol::SessionQueueItem> {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .session_queues
            .get(&task_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Ask the backend to take a queued message back. The queue stream stays
    /// the truth: the message leaves the list when the server drops it.
    pub fn request_queue_withdrawal(&self, task_id: TaskId, item_id: Uuid) {
        let mut inner = self.inner.lock().unwrap();
        inner
            .conversation
            .pending_queue_withdrawals
            .push((task_id, item_id));
        self.bump_ui_revision(&mut inner);
    }

    pub fn drain_queue_withdrawals(&self) -> Vec<(TaskId, Uuid)> {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .conversation
                .pending_queue_withdrawals,
        )
    }

    /// Ask the backend to change a session's queue. The queue stream stays the
    /// truth; only a refusal comes back, as a [`SessionQueueCommandResult`].
    pub fn request_session_queue_command(&self, command: SessionQueueCommand) {
        let mut inner = self.inner.lock().unwrap();
        inner.conversation.pending_queue_commands.push(command);
        self.bump_ui_revision(&mut inner);
    }

    pub fn drain_session_queue_commands(&self) -> Vec<SessionQueueCommand> {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .conversation
                .pending_queue_commands,
        )
    }

    pub fn publish_session_queue_result(&self, result: SessionQueueCommandResult) {
        let mut inner = self.inner.lock().unwrap();
        inner.conversation.session_queue_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    pub fn publish_task_drafts(&self, project_id: ProjectId, state: TaskDraftsState) {
        let mut inner = self.inner.lock().unwrap();
        if inner.conversation.task_drafts.get(&project_id) == Some(&state) {
            return;
        }
        inner.conversation.task_drafts.insert(project_id, state);
        self.bump_ui_revision(&mut inner);
    }

    pub fn task_drafts_state(&self, project_id: ProjectId) -> Option<TaskDraftsState> {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .task_drafts
            .get(&project_id)
            .cloned()
    }

    pub fn publish_task_context_refs(
        &self,
        task_id: TaskId,
        refs: Vec<backend_protocol::TaskContextRef>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        if inner.conversation.task_context_refs.get(&task_id) == Some(&refs) {
            return;
        }
        inner.conversation.task_context_refs.insert(task_id, refs);
        self.bump_ui_revision(&mut inner);
    }

    pub fn publish_task_references(&self, task_id: TaskId, state: TaskReferencesState) {
        let mut inner = self.inner.lock().unwrap();
        if inner.conversation.task_references.get(&task_id) == Some(&state) {
            return;
        }
        inner.conversation.task_references.insert(task_id, state);
        self.bump_ui_revision(&mut inner);
    }

    pub fn publish_task_references_loading(&self, task_id: TaskId) {
        let mut inner = self.inner.lock().unwrap();
        let last_good = inner
            .conversation
            .task_references
            .get(&task_id)
            .and_then(TaskReferencesState::last_good);
        let state = TaskReferencesState::Loading(last_good);
        if inner.conversation.task_references.get(&task_id) == Some(&state) {
            return;
        }
        inner.conversation.task_references.insert(task_id, state);
        self.bump_ui_revision(&mut inner);
    }

    pub fn publish_task_references_failed(&self, task_id: TaskId, error: String) {
        let mut inner = self.inner.lock().unwrap();
        let last_good = inner
            .conversation
            .task_references
            .get(&task_id)
            .and_then(TaskReferencesState::last_good);
        let state = TaskReferencesState::Failed { last_good, error };
        if inner.conversation.task_references.get(&task_id) == Some(&state) {
            return;
        }
        inner.conversation.task_references.insert(task_id, state);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_task_references(&self, task_id: TaskId) {
        let mut inner = self.inner.lock().unwrap();
        if !inner
            .conversation
            .pending_reference_refreshes
            .insert(task_id)
        {
            return;
        }
        let last_good = inner
            .conversation
            .task_references
            .get(&task_id)
            .and_then(TaskReferencesState::last_good);
        inner
            .conversation
            .task_references
            .insert(task_id, TaskReferencesState::Loading(last_good));
        self.bump_ui_revision(&mut inner);
    }

    pub fn drain_task_reference_refreshes(&self) -> Vec<TaskId> {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .pending_reference_refreshes
            .drain()
            .collect()
    }

    pub fn publish_task_last_message(
        &self,
        task_id: TaskId,
        message: backend_protocol::TaskLastMessageResponse,
    ) {
        let mut inner = self.inner.lock().unwrap();
        if inner.conversation.task_last_messages.get(&task_id) == Some(&message) {
            return;
        }
        inner
            .conversation
            .task_last_messages
            .insert(task_id, message);
        self.bump_ui_revision(&mut inner);
    }

    pub fn publish_run_approvals(
        &self,
        task_id: TaskId,
        run_id: RunId,
        approvals: Vec<backend_protocol::ApprovalRecord>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        let by_run = inner.conversation.approval_runs.entry(task_id).or_default();
        if by_run.get(&run_id) == Some(&approvals) {
            return;
        }
        by_run.insert(run_id, approvals);
        let merged = by_run
            .values()
            .flat_map(|approvals| approvals.iter().cloned())
            .collect::<Vec<_>>();
        inner.conversation.approvals.insert(task_id, merged);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_approval_response(&self, response: PendingApprovalResponse) {
        let mut inner = self.inner.lock().unwrap();
        inner
            .conversation
            .pending_approval_responses
            .retain(|pending| pending.approval_id != response.approval_id);
        inner.conversation.pending_approval_responses.push(response);
    }

    pub fn drain_approval_responses(&self) -> Vec<PendingApprovalResponse> {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .conversation
                .pending_approval_responses,
        )
    }

    pub fn publish_approval_response_result(&self, result: ApprovalResponseResult) {
        let mut inner = self.inner.lock().unwrap();
        if let Ok(status) = &result.result {
            if let Some(approval) = inner
                .conversation
                .approvals
                .get_mut(&result.task_id)
                .and_then(|approvals| {
                    approvals
                        .iter_mut()
                        .find(|approval| approval.id == result.approval_id)
                })
            {
                approval.status = status.clone();
            }
            if let Some(by_run) = inner.conversation.approval_runs.get_mut(&result.task_id) {
                for approvals in by_run.values_mut() {
                    if let Some(approval) = approvals
                        .iter_mut()
                        .find(|approval| approval.id == result.approval_id)
                    {
                        approval.status = status.clone();
                        break;
                    }
                }
            }
        }
        inner.conversation.approval_response_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    /// Ask the services thread to mount a task conversation. Repeated requests
    /// coalesce before the services tick and are idempotent once followed.
    pub fn select_task(&self, task_id: TaskId) {
        let mut inner = self.inner.lock().unwrap();
        inner
            .conversation
            .conversation_history_limits
            .entry(task_id)
            .or_insert(INITIAL_CONVERSATION_HISTORY_RUN_COUNT);
        let mut changed = false;
        if !inner.conversation.pending_open_tasks.contains(&task_id) {
            inner.conversation.pending_open_tasks.push(task_id);
        }
        if let std::collections::hash_map::Entry::Vacant(entry) =
            inner.conversation.conversation_entries.entry(task_id)
        {
            entry.insert(Arc::default());
            inner
                .conversation
                .dirty_conversation_entries
                .insert(task_id);
            changed = true;
        }
        if let std::collections::hash_map::Entry::Vacant(entry) =
            inner.conversation.conversation_streams.entry(task_id)
        {
            entry.insert(ConversationStreamState::Loading);
            changed = true;
        }
        if changed {
            self.bump_ui_revision(&mut inner);
        }
    }

    pub fn drain_open_tasks(&self) -> Vec<TaskId> {
        std::mem::take(&mut self.inner.lock().unwrap().conversation.pending_open_tasks)
    }

    pub fn request_run_lookup(&self, run_id: RunId) {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .pending_run_lookups
            .insert(run_id);
    }

    pub fn drain_run_lookups(&self) -> Vec<RunId> {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .pending_run_lookups
            .drain()
            .collect()
    }

    pub fn publish_run_lookup(&self, response: backend_protocol::TaskRunTaskProjectResponse) {
        let mut inner = self.inner.lock().unwrap();
        let record = response.project;
        let project = backend_protocol::Project {
            id: record.id,
            slug: record.slug,
            name: record.name,
            git_repo_path: record.git_repo_path,
            setup_script: record.setup_script,
            dev_script: record.dev_script,
            cleanup_script: record.cleanup_script,
            copy_files: record.copy_files,
            badge_color: record.badge_color,
            created_at: record.created_at,
            updated_at: record.updated_at,
            is_general: false,
        };
        if let Some(existing) = inner
            .core
            .projects
            .iter_mut()
            .find(|candidate| candidate.id == project.id)
        {
            *existing = project;
        } else {
            inner.core.projects.push(project);
        }

        let task = response.task;
        let task_id = task.id;
        if let Some(existing) = inner
            .core
            .tasks
            .iter_mut()
            .find(|candidate| candidate.id == task_id)
        {
            *existing = task;
        } else {
            inner.core.tasks.push(task);
        }

        let run = response.task_run;
        let state = inner.conversation.task_runs.entry(task_id).or_default();
        let mut runs = state.runs.to_vec();
        if let Some(existing) = runs.iter_mut().find(|candidate| candidate.id == run.id) {
            *existing = run;
        } else {
            runs.push(run);
        }
        *state = TaskRunsState {
            loading: false,
            runs: runs.into(),
        };
        self.bump_ui_revision(&mut inner);
    }

    /// Queue the cheap last-exchange request after the UI-side 120 ms hover
    /// debounce. Ready/loading/error results are reused until `updated_at`
    /// changes, matching the original query key.
    pub fn request_task_preview(&self, key: TaskPreviewKey) {
        let mut inner = self.inner.lock().unwrap();
        if inner
            .conversation
            .task_previews
            .get(&key.task_id)
            .is_some_and(|preview| {
                preview.updated_at == key.updated_at && preview.awaiting_input == key.awaiting_input
            })
        {
            return;
        }
        inner
            .conversation
            .pending_task_previews
            .retain(|pending| pending.task_id != key.task_id);
        inner.conversation.pending_task_previews.push(key.clone());
        let state = inner
            .conversation
            .task_previews
            .get(&key.task_id)
            .map(|previous| previous.state.clone())
            .filter(|state| matches!(state, TaskPreviewState::Ready(_)))
            .unwrap_or(TaskPreviewState::Loading);
        inner.conversation.task_previews.insert(
            key.task_id,
            TaskPreview {
                updated_at: key.updated_at,
                awaiting_input: key.awaiting_input,
                state,
            },
        );
        self.bump_ui_revision(&mut inner);
    }

    pub fn drain_task_previews(&self) -> Vec<TaskPreviewKey> {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .conversation
                .pending_task_previews,
        )
    }

    pub fn publish_task_preview(
        &self,
        key: TaskPreviewKey,
        result: Result<TaskPreviewContent, ()>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        let is_current = inner
            .conversation
            .task_previews
            .get(&key.task_id)
            .is_some_and(|preview| {
                preview.updated_at == key.updated_at && preview.awaiting_input == key.awaiting_input
            });
        if !is_current {
            return;
        }
        let state = match result {
            Ok(content) => TaskPreviewState::Ready(content),
            Err(()) => TaskPreviewState::Failed,
        };
        inner.conversation.task_previews.insert(
            key.task_id,
            TaskPreview {
                updated_at: key.updated_at,
                awaiting_input: key.awaiting_input,
                state,
            },
        );
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_task_session_preview(&self, task_id: TaskId, session_id: Uuid) {
        let mut inner = self.inner.lock().unwrap();
        let key = (task_id, session_id);
        if inner
            .conversation
            .task_session_previews
            .get(&key)
            .is_some_and(|state| !matches!(state, TaskSessionPreviewState::Failed))
            || !inner.conversation.pending_task_session_previews.insert(key)
        {
            return;
        }
        inner
            .conversation
            .task_session_previews
            .insert(key, TaskSessionPreviewState::Loading);
        self.bump_ui_revision(&mut inner);
    }

    pub fn drain_task_session_previews(&self) -> Vec<(TaskId, Uuid)> {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .pending_task_session_previews
            .drain()
            .collect()
    }

    pub fn publish_task_session_preview(
        &self,
        task_id: TaskId,
        session_id: Uuid,
        result: Result<backend_protocol::TaskLastMessageResponse, ()>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        let key = (task_id, session_id);
        let state = match result {
            Ok(exchange) => TaskSessionPreviewState::Ready(exchange),
            Err(()) => TaskSessionPreviewState::Failed,
        };
        if inner.conversation.task_session_previews.get(&key) != Some(&state) {
            inner.conversation.task_session_previews.insert(key, state);
            self.bump_ui_revision(&mut inner);
        }
    }

    pub fn request_project_open(&self, path: String) {
        let mut inner = self.inner.lock().unwrap();
        if !inner.conversation.pending_project_paths.contains(&path) {
            inner.conversation.pending_project_paths.push(path);
        }
    }

    pub fn drain_project_paths(&self) -> Vec<String> {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .conversation
                .pending_project_paths,
        )
    }

    pub fn publish_project_open(&self, result: ProjectOpenResult) {
        let mut inner = self.inner.lock().unwrap();
        if let Ok(project) = &result.result {
            if let Some(existing) = inner
                .core
                .projects
                .iter_mut()
                .find(|existing| existing.id == project.id)
            {
                *existing = project.clone();
            } else {
                inner.core.projects.push(project.clone());
            }
        }
        inner.conversation.project_open_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_general_chat(&self) {
        self.inner.lock().unwrap().conversation.pending_general_chat = true;
    }

    pub fn drain_general_chat_request(&self) -> bool {
        std::mem::take(&mut self.inner.lock().unwrap().conversation.pending_general_chat)
    }

    pub fn publish_general_chat(&self, result: Result<backend_protocol::Project, String>) {
        let mut inner = self.inner.lock().unwrap();
        if let Ok(project) = &result {
            if let Some(existing) = inner
                .core
                .projects
                .iter_mut()
                .find(|existing| existing.id == project.id)
            {
                *existing = project.clone();
            } else {
                inner.core.projects.push(project.clone());
            }
        }
        inner.conversation.general_chat_results.push(result);
        self.bump_ui_revision(&mut inner);
    }
}
