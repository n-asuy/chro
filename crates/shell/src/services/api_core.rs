use backend_protocol::{NavProject, RunId, Task, TaskId};

use super::BackendState;
use std::collections::HashMap;
use std::sync::Arc;
use ui_core::host::Tick;
use ui_core::host_events::HookEvent;

use super::{
    ApiCommand, ApiInner, ApiSnapshot, PendingTaskFork, PendingTaskStatusChange, SharedApiState,
    TaskForkResult, TaskTitleResult,
};

impl SharedApiState {
    pub(super) fn bump_ui_revision(&self, inner: &mut ApiInner) {
        inner.ui.revision = inner.ui.revision.wrapping_add(1);
        self.ui_feed_notify.notify_one();
    }

    /// Wait until `last_revision` is stale.
    ///
    /// A change published in the check-to-wait gap leaves a permit behind, so
    /// the wait returns at once. Stale permits are harmless: the loop
    /// re-checks the authoritative revision.
    pub async fn wait_for_ui_feed_change(&self, last_revision: u64) {
        loop {
            if self.inner.lock().unwrap().ui.revision != last_revision {
                return;
            }
            self.ui_feed_notify.notified().await;
        }
    }

    /// Re-derive a task's flat transcript after any of its inputs changed.
    /// Runs keep their entries; the flat list only re-points at them (entry
    /// payloads are shared), so a live patch costs the loaded run count, not
    /// a copy of every loaded entry.
    pub(super) fn rebuild_conversation_locked(inner: &mut ApiInner, task_id: TaskId) -> bool {
        let conversation = &mut inner.conversation;
        let streaming_run_id = conversation.streaming_run_ids.get(&task_id).copied();
        let authoritative = conversation
            .task_runs
            .get(&task_id)
            .map(|state| {
                state
                    .runs
                    .iter()
                    .map(|run| (run.id, run))
                    .collect::<HashMap<_, _>>()
            })
            .unwrap_or_default();
        if let Some(states) = conversation.conversation_runs.get_mut(&task_id) {
            for state in states.values_mut() {
                let run = authoritative.get(&state.run_id);
                if let Some(run) = run {
                    state.created_at = run.created_at;
                }
                let database_loading = run.is_some_and(|run| {
                    matches!(
                        run.status,
                        backend_protocol::RunStatus::Pending | backend_protocol::RunStatus::Running
                    )
                });
                state.loading = Some(state.run_id) == streaming_run_id || database_loading;
            }
        }
        let sessions = conversation
            .task_sessions
            .get(&task_id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let next = backend_protocol::flatten_conversation_entries(
            conversation
                .conversation_runs
                .get(&task_id)
                .into_iter()
                .flat_map(HashMap::values),
            sessions,
        );
        if conversation
            .conversation_entries
            .get(&task_id)
            .is_some_and(|current| **current == next)
        {
            return false;
        }
        conversation
            .conversation_entries
            .insert(task_id, Arc::new(next));
        conversation.dirty_conversation_entries.insert(task_id);
        true
    }

    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn with_launch_metrics(
        mut self,
        metrics: Option<crate::metrics::LaunchMetrics>,
    ) -> Self {
        self.launch_metrics = metrics;
        self
    }

    pub(super) fn mark_launch(&self, name: &'static str) {
        if let Some(metrics) = &self.launch_metrics {
            let ready_before = metrics.startup_metadata_received();
            metrics.mark(name);
            if !ready_before && metrics.startup_metadata_received() {
                // Empty authoritative results may not change any payload.
                // Publish the readiness transition so the shell can apply it
                // before measuring a callback as real content.
                let mut inner = self.inner.lock().unwrap();
                self.bump_ui_revision(&mut inner);
            }
        }
    }

    pub fn publish(&self, snapshot: ApiSnapshot) {
        self.inner.lock().unwrap().core.snapshot = snapshot;
    }

    /// The window state last published by the shell.
    pub fn snapshot(&self) -> ApiSnapshot {
        self.inner.lock().unwrap().core.snapshot.clone()
    }

    /// Queue a command for the shell and wake it.
    pub fn push_api_command(&self, command: ApiCommand) {
        let mut inner = self.inner.lock().unwrap();
        inner.core.commands.push(command);
        self.bump_ui_revision(&mut inner);
    }

    /// Queue a view command built around its new ticket, and return the
    /// ticket. Its outcome arrives through [`Self::take_command_outcome`]
    /// once the shell applied it and published the window state showing it.
    pub fn push_view_command(&self, command: impl FnOnce(u64) -> ApiCommand) -> u64 {
        let mut inner = self.inner.lock().unwrap();
        inner.core.last_command_ticket += 1;
        let ticket = inner.core.last_command_ticket;
        inner.core.commands.push(command(ticket));
        self.bump_ui_revision(&mut inner);
        ticket
    }

    /// Publish the window state and the outcome of a view command together,
    /// so whoever reads the outcome then reads a state that shows it.
    pub fn settle_view_command(
        &self,
        snapshot: ApiSnapshot,
        ticket: u64,
        outcome: super::CommandOutcome,
    ) {
        let mut inner = self.inner.lock().unwrap();
        inner.core.snapshot = snapshot;
        inner.core.command_outcomes.insert(ticket, outcome);
    }

    /// The outcome of the view command with `ticket`, once; `None` while it
    /// is still pending.
    pub fn take_command_outcome(&self, ticket: u64) -> Option<super::CommandOutcome> {
        self.inner
            .lock()
            .unwrap()
            .core
            .command_outcomes
            .remove(&ticket)
    }

    /// Stop keeping the outcome of a command nobody waits for any more.
    pub fn forget_command(&self, ticket: u64) {
        self.inner
            .lock()
            .unwrap()
            .core
            .command_outcomes
            .remove(&ticket);
    }

    pub fn publish_accessibility(
        &self,
        snapshot: std::sync::Arc<crate::accessibility::AccessibilitySnapshot>,
    ) {
        self.inner.lock().unwrap().core.accessibility = Some(snapshot);
    }

    /// The window's accessibility tree as last published.
    pub fn accessibility(
        &self,
    ) -> Option<std::sync::Arc<crate::accessibility::AccessibilitySnapshot>> {
        self.inner.lock().unwrap().core.accessibility.clone()
    }

    /// Ask the server which of these sessions exist (archived); the answer
    /// arrives as a [`super::SessionCheck`] on the feed.
    pub fn request_session_check(&self, task_ids: impl IntoIterator<Item = TaskId>) {
        let mut inner = self.inner.lock().unwrap();
        inner.core.pending_session_checks.extend(task_ids);
        self.bump_ui_revision(&mut inner);
    }

    pub fn drain_session_checks(&self) -> Vec<TaskId> {
        self.inner
            .lock()
            .unwrap()
            .core
            .pending_session_checks
            .drain()
            .collect()
    }

    pub fn publish_session_check(&self, check: super::SessionCheck) {
        let mut inner = self.inner.lock().unwrap();
        inner.core.session_checks.push(check);
        self.bump_ui_revision(&mut inner);
    }

    /// The backend project list, including projects with no tasks.
    pub fn projects(&self) -> Vec<backend_protocol::Project> {
        self.inner.lock().unwrap().core.projects.clone()
    }

    /// The projected session list.
    pub fn nav(&self) -> Vec<NavProject> {
        self.inner.lock().unwrap().core.nav.clone()
    }

    /// Queue one agent hook event for the shell. Run-state tracking stays with
    /// the desktop hook listener, which converts its events at that boundary.
    pub fn publish_hook_event(&self, event: HookEvent) {
        let mut inner = self.inner.lock().unwrap();
        inner.core.hook_events.push(event);
        self.bump_ui_revision(&mut inner);
    }

    pub fn publish_backend(&self, phase: BackendState) {
        let mut inner = self.inner.lock().unwrap();
        if inner.core.backend_phase != phase {
            inner.core.backend_phase = phase;
            self.bump_ui_revision(&mut inner);
        }
    }

    pub fn publish_ui_event(&self, event: backend_protocol::UiEventPayload) {
        let mut inner = self.inner.lock().unwrap();
        inner.core.ui_events.push(event);
        self.bump_ui_revision(&mut inner);
    }

    /// Publish the projected session list (services thread → shell).
    pub fn publish_nav(&self, nav: Vec<NavProject>) {
        let mut inner = self.inner.lock().unwrap();
        if inner.core.nav != nav {
            inner.core.nav = nav;
            self.bump_ui_revision(&mut inner);
        }
    }

    pub fn publish_projects(&self, projects: Vec<backend_protocol::Project>) {
        let mut inner = self.inner.lock().unwrap();
        if inner.core.projects != projects {
            inner.core.projects = projects;
            self.bump_ui_revision(&mut inner);
        }
        drop(inner);
        self.mark_launch("projects_published_ms");
    }

    pub fn publish_project_record(&self, project: backend_protocol::Project) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(existing) = inner
            .core
            .projects
            .iter_mut()
            .find(|entry| entry.id == project.id)
        {
            if existing == &project {
                return;
            }
            *existing = project;
        } else {
            inner.core.projects.push(project);
        }
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_project_badge_color(
        &self,
        project_id: backend_protocol::ProjectId,
        badge_color: Option<String>,
    ) {
        self.inner
            .lock()
            .unwrap()
            .core
            .pending_project_badge_colors
            .insert(project_id, badge_color);
    }

    pub fn drain_project_badge_colors(
        &self,
    ) -> HashMap<backend_protocol::ProjectId, Option<String>> {
        std::mem::take(&mut self.inner.lock().unwrap().core.pending_project_badge_colors)
    }

    /// `now` is the caller's current tick, from the process clock.
    pub fn request_path_probes(
        &self,
        scope: backend_protocol::PathProbeScope,
        paths: Vec<String>,
        now: Tick,
    ) {
        let mut inner = self.inner.lock().unwrap();
        for path in paths {
            let key = (scope, path.clone());
            if !inner.core.path_probes.reserve(key, now) {
                continue;
            }
            inner
                .core
                .pending_path_probes
                .entry(scope)
                .or_default()
                .push(path);
        }
    }

    pub fn drain_path_probes(
        &self,
        now: Tick,
    ) -> HashMap<backend_protocol::PathProbeScope, Vec<String>> {
        let mut inner = self.inner.lock().unwrap();
        for (scope, path) in inner.core.path_probes.ready_retries(now) {
            inner
                .core
                .pending_path_probes
                .entry(scope)
                .or_default()
                .push(path);
        }
        std::mem::take(&mut inner.core.pending_path_probes)
    }

    pub fn publish_path_probes(
        &self,
        scope: backend_protocol::PathProbeScope,
        paths: Vec<String>,
        results: Vec<backend_protocol::PathProbe>,
        now: Tick,
    ) {
        let mut inner = self.inner.lock().unwrap();
        for (path, result) in paths.into_iter().zip(results) {
            inner.core.path_probes.publish((scope, path), result, now);
        }
        self.bump_ui_revision(&mut inner);
    }

    pub fn fail_path_probes(
        &self,
        scope: backend_protocol::PathProbeScope,
        paths: &[String],
        now: Tick,
    ) {
        let mut inner = self.inner.lock().unwrap();
        for path in paths {
            inner.core.path_probes.fail(&(scope, path.clone()), now);
        }
        self.bump_ui_revision(&mut inner);
    }

    pub fn publish_tasks(&self, tasks: Vec<Task>) {
        self.publish_task_icons(&tasks);
        let mut inner = self.inner.lock().unwrap();
        if inner.core.tasks != tasks {
            inner.core.tasks = tasks;
            self.bump_ui_revision(&mut inner);
        }
        drop(inner);
        self.mark_launch("sessions_published_ms");
    }

    pub fn begin_task_stream_epoch(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.core.task_stream_epoch = inner.core.task_stream_epoch.wrapping_add(1);
        self.bump_ui_revision(&mut inner);
    }

    pub fn publish_task_record(&self, task: Task) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(existing) = inner
            .core
            .tasks
            .iter_mut()
            .find(|entry| entry.id == task.id)
        {
            if existing == &task {
                return;
            }
            *existing = task;
        } else {
            inner.core.tasks.push(task);
        }
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_task_status_change(
        &self,
        task_id: TaskId,
        status: backend_protocol::TaskStatus,
        cancel_active_first: bool,
    ) {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .pending_task_status_changes
            .push(PendingTaskStatusChange {
                task_id,
                status,
                cancel_active_first,
            });
    }

    pub fn drain_task_status_changes(&self) -> Vec<PendingTaskStatusChange> {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .conversation
                .pending_task_status_changes,
        )
    }

    /// Keep only the newest unsent title for a task. The original disables the
    /// input while saving, but coalescing also makes API-driven edits safe.
    pub fn request_task_title_change(&self, task_id: TaskId, title: String) {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .pending_task_title_changes
            .insert(task_id, title);
    }

    pub fn drain_task_title_changes(&self) -> Vec<(TaskId, String)> {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .pending_task_title_changes
            .drain()
            .collect()
    }

    pub fn publish_task_title_result(&self, result: TaskTitleResult) {
        let mut inner = self.inner.lock().unwrap();
        if let Ok(task) = &result.result {
            if let Some(existing) = inner
                .core
                .tasks
                .iter_mut()
                .find(|entry| entry.id == task.id)
            {
                *existing = task.clone();
            } else {
                inner.core.tasks.push(task.clone());
            }
        }
        inner.conversation.task_title_results.push(result);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_task_fork(
        &self,
        source_task_id: TaskId,
        workspace: Option<backend_protocol::ForkWorkspace>,
    ) {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .pending_task_forks
            .push(PendingTaskFork {
                source_task_id,
                source_run_id: None,
                workspace,
            });
    }

    pub fn request_run_fork(
        &self,
        source_task_id: TaskId,
        source_run_id: RunId,
        workspace: Option<backend_protocol::ForkWorkspace>,
    ) {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .pending_task_forks
            .push(PendingTaskFork {
                source_task_id,
                source_run_id: Some(source_run_id),
                workspace,
            });
    }

    pub fn drain_task_forks(&self) -> Vec<PendingTaskFork> {
        std::mem::take(&mut self.inner.lock().unwrap().conversation.pending_task_forks)
    }

    pub fn publish_task_fork_result(&self, result: TaskForkResult) {
        let mut inner = self.inner.lock().unwrap();
        if let Ok(response) = &result.result {
            if let Some(existing) = inner
                .core
                .tasks
                .iter_mut()
                .find(|task| task.id == response.task.id)
            {
                *existing = response.task.clone();
            } else {
                inner.core.tasks.push(response.task.clone());
            }
        }
        inner.conversation.task_fork_results.push(result);
        self.bump_ui_revision(&mut inner);
    }
}
