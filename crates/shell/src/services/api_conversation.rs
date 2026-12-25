use std::collections::HashSet;
use std::sync::Arc;

use backend_protocol::{
    DisplayEntry, KeyedEvent, ProjectId, RunConversationState, RunId, TaskId, TaskSession,
};
use uuid::Uuid;

use super::{
    ApprovalResponseResult, ConversationStreamState, PendingApprovalResponse, ProjectOpenResult,
    PromptCancelRequest, PromptDispatchResult, QueuedPrompt, SessionQueueCommand,
    SessionQueueCommandResult, SharedApiState, TaskDraftsState, TaskPreview, TaskPreviewContent,
    TaskPreviewKey, TaskPreviewState, TaskPromotion, TaskReferencesState, TaskSessionPreviewState,
    TurnPageState, INITIAL_CONVERSATION_HISTORY_RUN_COUNT,
};

/// Rows of a keyed stream as `T`, skipping rows that do not decode.
fn decode_rows<T: serde::de::DeserializeOwned>(rows: Vec<serde_json::Value>) -> Vec<T> {
    rows.into_iter().filter_map(decode_row).collect()
}

fn decode_row<T: serde::de::DeserializeOwned>(row: serde_json::Value) -> Option<T> {
    serde_json::from_value(row)
        .inspect_err(|error| tracing::warn!(target: "backend", %error, "undecodable stream row"))
        .ok()
}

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
        self.await_task_run(task_id, None);
    }

    pub(super) fn await_task_run(&self, task_id: TaskId, expected: Option<RunId>) {
        let mut inner = self.inner.lock().unwrap();
        let changed = inner
            .conversation
            .task_runs
            .update_or_default(task_id, |state| {
                // The feed can beat the start response. Waiting again would
                // block image uploads until the next change, often run exit.
                if expected.is_some_and(|id| state.runs().iter().any(|run| run.id == id)) {
                    return false;
                }
                !std::mem::replace(&mut state.loading, true)
            });
        if changed {
            self.bump_ui_revision(&mut inner);
        }
    }

    /// Apply what the session's run stream changed, run by run (see
    /// [`backend_protocol::RunWindow`]). Only the changed runs are decoded.
    pub fn publish_task_run_changes(&self, task_id: TaskId, changes: Vec<KeyedEvent>) {
        let mut inner = self.inner.lock().unwrap();
        let changed = inner
            .conversation
            .task_runs
            .update_or_default(task_id, |state| {
                let mut changed = std::mem::replace(&mut state.loading, false);
                for change in changes {
                    changed |= match change {
                        KeyedEvent::Snapshot { rows, meta } => {
                            let has_older = meta
                                .and_then(|meta| {
                                    serde_json::from_value::<backend_protocol::RunWindowMeta>(meta)
                                        .ok()
                                })
                                .is_some_and(|meta| meta.has_older);
                            state.window.reset(decode_rows(rows), has_older);
                            true
                        }
                        KeyedEvent::Upsert(row) => decode_row::<backend_protocol::Run>(row)
                            .is_some_and(|run| state.window.upsert(run)),
                        KeyedEvent::Remove(key) => key
                            .parse::<RunId>()
                            .is_ok_and(|run_id| state.window.remove(&run_id)),
                        KeyedEvent::Meta(_) => false,
                    };
                }
                changed
            });
        if changed {
            Self::settle_task_runs_locked(&mut inner, task_id);
            self.bump_ui_revision(&mut inner);
        }
    }

    /// Replace the session's runs with a complete list.
    #[cfg(test)]
    pub fn publish_task_runs(&self, task_id: TaskId, runs: Vec<backend_protocol::Run>) {
        let mut inner = self.inner.lock().unwrap();
        let next = super::TaskRunsState {
            loading: false,
            window: backend_protocol::RunWindow::from_snapshot(runs, false),
        };
        if inner.conversation.task_runs.get(&task_id) == Some(&next) {
            return;
        }
        inner.conversation.task_runs.insert(task_id, next);
        Self::settle_task_runs_locked(&mut inner, task_id);
        self.bump_ui_revision(&mut inner);
    }

    /// The session's run window as last published.
    pub(super) fn task_run_window(
        &self,
        task_id: TaskId,
    ) -> backend_protocol::RunWindow<backend_protocol::Run> {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .task_runs
            .get(&task_id)
            .map(|state| state.window.clone())
            .unwrap_or_default()
    }

    /// After the runs changed: forget prompt runs that finished, and re-derive
    /// the transcript.
    fn settle_task_runs_locked(inner: &mut super::ApiInner, task_id: TaskId) {
        let conversation = &mut inner.conversation;
        if let Some(state) = conversation.task_runs.get(&task_id) {
            let runs = state.runs();
            conversation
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
        }
        Self::rebuild_conversation_locked(inner, task_id);
    }

    /// Ask the services loop for a page of the session's turns, once.
    fn request_turn_page_locked(
        inner: &mut super::ApiInner,
        task_id: TaskId,
        start: backend_protocol::TurnPageStart,
    ) {
        inner
            .conversation
            .turn_pages
            .entry((task_id, start))
            .or_insert(TurnPageState::Requested);
    }

    /// The turn pages asked for and not yet started; they are loading from
    /// here on.
    pub(super) fn drain_turn_page_requests(
        &self,
    ) -> Vec<(TaskId, backend_protocol::TurnPageStart)> {
        let mut inner = self.inner.lock().unwrap();
        let mut started = Vec::new();
        for (key, state) in &mut inner.conversation.turn_pages {
            if *state == TurnPageState::Requested {
                *state = TurnPageState::Loading;
                started.push(*key);
            }
        }
        started
    }

    /// Commit a page of turns: a page just older than the window extends its
    /// range, one read through a fork's anchor is held apart. The history
    /// load that asked for it then continues.
    pub(super) fn publish_turn_page(
        &self,
        task_id: TaskId,
        start: backend_protocol::TurnPageStart,
        page: Result<backend_protocol::TaskTurnsPage, String>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        inner.conversation.turn_pages.remove(&(task_id, start));
        let page = match page {
            Ok(page) => page,
            Err(error) => {
                tracing::warn!(target: "backend", task = %task_id, ?start, %error, "turn page unavailable");
                inner
                    .conversation
                    .conversation_streams
                    .insert(task_id, ConversationStreamState::HistoryLoadFailed);
                self.bump_ui_revision(&mut inner);
                return;
            }
        };
        if !inner.conversation.task_runs.contains_key(&task_id) {
            return;
        }
        inner.conversation.task_runs.update(&task_id, |state| {
            match start {
                backend_protocol::TurnPageStart::Before(floor)
                    if state.window.floor_id() == Some(floor) =>
                {
                    state.window.extend_older(page.runs, page.has_older);
                }
                // The window moved while the page was read (a new snapshot):
                // its runs are still true, just not adjacent to the range.
                _ => state.window.hold(page.runs),
            }
            true
        });
        let sessions = inner.conversation.task_sessions.entry(task_id).or_default();
        for session in page.sessions {
            match sessions.iter_mut().find(|held| held.id == session.id) {
                Some(held) => *held = session,
                None => sessions.push(session),
            }
        }
        inner.conversation.pending_history_loads.insert(task_id);
        Self::settle_task_runs_locked(&mut inner, task_id);
        self.bump_ui_revision(&mut inner);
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
        let historic = state.window.contiguous().filter(|run| {
            Some(&run.id) != active
                && !matches!(
                    run.status,
                    backend_protocol::RunStatus::Running | backend_protocol::RunStatus::Pending
                )
        });
        // Runs past the window are missing too; the next page reads them.
        let missing = historic
            .clone()
            .filter(|run| !inner.conversation.historic_runs_loaded.contains(&run.id))
            .count()
            + usize::from(state.window.has_older());
        let loading = state.loading
            || inner.conversation.pending_history_loads.contains(&task_id)
            || inner
                .conversation
                .turn_pages
                .keys()
                .any(|(page_task, _)| *page_task == task_id)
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
                    .window
                    .contiguous()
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
        let contiguous = state.window.contiguous().cloned().collect::<Vec<_>>();
        state.loading
            || backend_protocol::unloaded_historic_runs(
                &contiguous,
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
        let window = inner
            .conversation
            .task_runs
            .get(&task_id)
            .map(|state| state.window.clone())
            .unwrap_or_default();
        let runs = window.rows();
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
        let contiguous = window.contiguous().cloned().collect::<Vec<_>>();
        let mut candidates = backend_protocol::unloaded_historic_runs(
            &contiguous,
            active_run_id,
            &HashSet::new(),
            limit,
        );
        // The window ends before the history the reader asked for: read the
        // next page just older than it.
        let historic_in_window = contiguous
            .iter()
            .filter(|run| {
                Some(run.id) != active_run_id
                    && !matches!(
                        run.status,
                        backend_protocol::RunStatus::Pending | backend_protocol::RunStatus::Running
                    )
            })
            .count();
        if window.has_older() && historic_in_window < limit {
            if let Some(floor) = window.floor_id() {
                Self::request_turn_page_locked(
                    &mut inner,
                    task_id,
                    backend_protocol::TurnPageStart::Before(floor),
                );
            }
        }
        if let Some(anchors) = inner
            .conversation
            .fork_history_anchors
            .get(&task_id)
            .cloned()
        {
            let mut ordered = runs.iter().collect::<Vec<_>>();
            ordered.sort_by_key(|run| run.created_at);
            for anchor in anchors {
                // A fork's anchor older than the window is read with the runs
                // just before it, held apart from the window's range.
                if let Some(anchor) = anchor.filter(|anchor| {
                    window.has_older() && !ordered.iter().any(|run| run.id == *anchor)
                }) {
                    Self::request_turn_page_locked(
                        &mut inner,
                        task_id,
                        backend_protocol::TurnPageStart::Through(anchor),
                    );
                    continue;
                }
                let end = match anchor {
                    Some(anchor) => ordered
                        .iter()
                        .position(|run| run.id == anchor)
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
                    .and_then(|state| state.runs().iter().find(|run| run.id == run_id))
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
                .and_then(|state| state.runs().iter().find(|run| run.id == run_id))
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

    /// Apply what the session stream changed, session by session. A change
    /// to the session of a run the window does not reach is ignored, like a
    /// change to that run.
    pub fn publish_task_session_changes(&self, task_id: TaskId, changes: Vec<KeyedEvent>) {
        let mut inner = self.inner.lock().unwrap();
        let conversation = &mut inner.conversation;
        let window = conversation
            .task_runs
            .get(&task_id)
            .map(|state| state.window.clone())
            .unwrap_or_default();
        let sessions = conversation.task_sessions.entry(task_id).or_default();
        let mut changed = false;
        for change in changes {
            match change {
                KeyedEvent::Snapshot { rows, .. } => {
                    let next = decode_rows::<TaskSession>(rows);
                    // Sessions of runs read by pages stay: the snapshot only
                    // covers the window it opens with.
                    let kept = sessions
                        .iter()
                        .filter(|held| {
                            !next.iter().any(|session| session.id == held.id)
                                && held.task_run_id.is_some_and(|run_id| {
                                    window.rows().iter().any(|run| run.id == run_id)
                                })
                        })
                        .cloned()
                        .collect::<Vec<_>>();
                    *sessions = next;
                    sessions.extend(kept);
                    changed = true;
                }
                KeyedEvent::Upsert(row) => {
                    let Some(session) = decode_row::<TaskSession>(row) else {
                        continue;
                    };
                    if let Some(held) = sessions.iter_mut().find(|held| held.id == session.id) {
                        if *held != session {
                            *held = session;
                            changed = true;
                        }
                    } else if window.reaches(session.created_at)
                        || session
                            .task_run_id
                            .is_none_or(|run_id| window.rows().iter().any(|run| run.id == run_id))
                    {
                        sessions.push(session);
                        changed = true;
                    }
                }
                KeyedEvent::Remove(key) => {
                    let before = sessions.len();
                    sessions.retain(|held| held.id.to_string() != key);
                    changed |= sessions.len() != before;
                }
                KeyedEvent::Meta(_) => {}
            }
        }
        if changed {
            Self::rebuild_conversation_locked(&mut inner, task_id);
            self.bump_ui_revision(&mut inner);
        }
    }

    /// The runs of the sessions held for a task, in order held.
    #[cfg(test)]
    pub(super) fn task_session_run_ids(&self, task_id: TaskId) -> Vec<RunId> {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .task_sessions
            .get(&task_id)
            .into_iter()
            .flatten()
            .filter_map(|session| session.task_run_id)
            .collect()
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

    /// The projects whose draft feeds the window reads. Projects leaving the
    /// set lose their feed and their drafts.
    pub fn sync_task_draft_projects(&self, projects: HashSet<ProjectId>) {
        let mut inner = self.inner.lock().unwrap();
        let conversation = &mut inner.conversation;
        if conversation.task_draft_projects.as_ref() == Some(&projects) {
            return;
        }
        conversation
            .task_drafts
            .retain(|project, _| projects.contains(project));
        conversation.task_draft_projects = Some(projects);
        conversation.task_draft_projects_changed = true;
    }

    pub fn take_task_draft_projects_change(&self) -> Option<HashSet<ProjectId>> {
        let mut inner = self.inner.lock().unwrap();
        let conversation = &mut inner.conversation;
        std::mem::take(&mut conversation.task_draft_projects_changed)
            .then(|| conversation.task_draft_projects.clone())
            .flatten()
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
            inner
                .conversation
                .approvals
                .update(&result.task_id, |approvals| {
                    approvals
                        .iter_mut()
                        .find(|approval| approval.id == result.approval_id)
                        .is_some_and(|approval| {
                            approval.status = status.clone();
                            true
                        })
                });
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
        if !inner
            .conversation
            .conversation_streams
            .contains_key(&task_id)
        {
            inner
                .conversation
                .conversation_streams
                .insert(task_id, ConversationStreamState::Loading);
            changed = true;
        }
        if changed {
            self.bump_ui_revision(&mut inner);
        }
    }

    pub fn drain_open_tasks(&self) -> Vec<TaskId> {
        std::mem::take(&mut self.inner.lock().unwrap().conversation.pending_open_tasks)
    }

    /// The sessions this window shows, in tabs and cards. One that leaves
    /// the set is released: its follower stops and its conversation is
    /// forgotten, and showing it again loads it afresh. A session the
    /// services opened on their own (one just started) is kept until the
    /// window has shown it and stopped.
    pub fn sync_shown_tasks(&self, shown: HashSet<TaskId>) {
        let mut inner = self.inner.lock().unwrap();
        let conversation = &mut inner.conversation;
        if conversation.shown_tasks == shown {
            return;
        }
        let released = conversation
            .shown_tasks
            .difference(&shown)
            .copied()
            .collect::<Vec<_>>();
        conversation
            .pending_open_tasks
            .retain(|task| !released.contains(task));
        conversation.released_tasks.extend(released);
        conversation.shown_tasks = shown;
    }

    pub fn drain_released_tasks(&self) -> Vec<TaskId> {
        std::mem::take(&mut self.inner.lock().unwrap().conversation.released_tasks)
    }

    /// Drops everything followed for `task_id`. Call it once the task's
    /// follower has stopped, so nothing publishes it back.
    pub fn forget_task(&self, task_id: TaskId) {
        let mut inner = self.inner.lock().unwrap();
        let conversation = &mut inner.conversation;
        let runs = conversation
            .conversation_runs
            .remove(&task_id)
            .unwrap_or_default();
        for run_id in runs.keys() {
            conversation.historic_runs_loading.remove(run_id);
            conversation.historic_runs_loaded.remove(run_id);
        }
        conversation.task_runs.remove(&task_id);
        conversation.streaming_run_ids.remove(&task_id);
        conversation.conversation_history_limits.remove(&task_id);
        conversation.pending_history_loads.remove(&task_id);
        conversation.fork_history_anchors.remove(&task_id);
        conversation.task_sessions.remove(&task_id);
        conversation
            .turn_pages
            .retain(|(page_task, _), _| *page_task != task_id);
        conversation.session_queues.remove(&task_id);
        conversation.task_context_refs.remove(&task_id);
        conversation.task_references.remove(&task_id);
        conversation.pending_reference_refreshes.remove(&task_id);
        conversation.conversation_entries.remove(&task_id);
        conversation.dirty_conversation_entries.remove(&task_id);
        conversation.conversation_streams.remove(&task_id);
        conversation.approvals.remove(&task_id);
        conversation.approval_runs.remove(&task_id);
        conversation.forgotten_tasks.push(task_id);
        self.bump_ui_revision(&mut inner);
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
        inner
            .core
            .projects
            .upsert(response.project, |held, project| held.id == project.id);
        let task_id = response.task.id;
        inner
            .core
            .tasks
            .upsert(response.task, |held, task| held.id == task.id);
        inner
            .conversation
            .task_runs
            .update_or_default(task_id, |state| {
                state.window.hold(vec![response.task_run]);
                state.loading = false;
                true
            });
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
            inner
                .core
                .projects
                .upsert(project.clone(), |held, project| held.id == project.id);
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
            inner
                .core
                .projects
                .upsert(project.clone(), |held, project| held.id == project.id);
        }
        inner.conversation.general_chat_results.push(result);
        self.bump_ui_revision(&mut inner);
    }
}
