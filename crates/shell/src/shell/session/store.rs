//! The session data a window shows: what the services feed (projects, the
//! session list, runs, live logs, approvals, previews, references) and the
//! writes this window has in flight on it (sends, provisional and promoted
//! rows, renames). The store is an entity: every change is published as a
//! [`SessionChanges`], which the views that show sessions subscribe to.

use super::super::*;
use crate::services::{apply_map_delta, SessionFeedDelta, TaskReferenceLists, TaskReferencesState};
use crate::session_run_state::{project_session, LocalSend, SessionSignals};

/// A feed and where each of its tasks sits in it.
type TaskPositions = (Rc<Vec<backend_protocol::Task>>, HashMap<TaskId, usize>);

#[derive(Default)]
pub(in crate::shell) struct SessionStore {
    /// See [`Self::revision`].
    revision: u64,
    backend_projects: Vec<backend_protocol::Project>,
    project_paths: ProjectPaths,
    /// The task feed. It is replaced as a whole, never edited in place, so
    /// derived lists can recognize it by identity.
    backend_tasks: Rc<Vec<backend_protocol::Task>>,
    /// Position of each task in `backend_tasks`, built on the first lookup
    /// after the feed changes.
    task_positions: RefCell<Option<TaskPositions>>,
    display_tasks: TaskListMemo<DisplayInputs>,
    /// Every known session addressable by the slug agents write in prose.
    sessions_by_slug: HashMap<String, TaskId>,
    path_probes:
        HashMap<(backend_protocol::PathProbeScope, String), Option<backend_protocol::PathProbe>>,
    task_runs: HashMap<TaskId, TaskRunsState>,
    /// Live log ownership is independent from the task-runs DB projection.
    /// It keeps Stop, shimmer, and sidebar activity correct through a stale
    /// terminal patch until the log protocol actually finishes the turn.
    streaming_run_ids: HashMap<TaskId, backend_protocol::RunId>,
    approvals: HashMap<TaskId, Vec<backend_protocol::ApprovalRecord>>,
    task_previews: HashMap<TaskId, TaskPreview>,
    task_session_previews: HashMap<(TaskId, Uuid), TaskSessionPreviewState>,
    /// Each session's references to other sessions, as it wrote them.
    task_context_refs: HashMap<TaskId, Vec<backend_protocol::TaskContextRef>>,
    /// The sessions each session refers to and is referred to by.
    task_references: HashMap<TaskId, TaskReferencesState>,
    task_last_messages: HashMap<TaskId, backend_protocol::TaskLastMessageResponse>,
    /// What each session last ran with, from its newest run.
    task_executor_profiles: HashMap<TaskId, ExecutorProfileId>,
    local: LocalWrites,
    /// Advances with every write in flight, so the displayed list keys on
    /// it instead of comparing the writes.
    local_revision: u64,
}

/// The writes this window has sent and the backend has not confirmed yet.
/// The displayed list and every session's activity read them together with
/// the feed.
#[derive(Default)]
pub(in crate::shell) struct LocalWrites {
    /// A send or stop in flight, by the tab it came from.
    pub(in crate::shell) pending_prompts: HashMap<TabId, PendingPromptState>,
    /// The row each send shows until the feed carries its task's update.
    pub(in crate::shell) pending_task_rows: HashMap<TabId, PendingTaskOverlay>,
    /// Sessions a create result named before the feed lists them.
    pub(in crate::shell) promoted_tasks: HashMap<TaskId, backend_protocol::Task>,
    /// Titles a rename saved before the feed carries them.
    pub(in crate::shell) title_overrides: HashMap<TaskId, String>,
}

impl LocalWrites {
    /// Drops the send of `tab_id` and the row it shows.
    pub(in crate::shell) fn end_send(&mut self, tab_id: TabId) {
        self.pending_prompts.remove(&tab_id);
        self.pending_task_rows.remove(&tab_id);
    }
}

/// What changed in the store, so each view redraws only what shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::shell) struct SessionChanges {
    /// A relative-time label the session lists show ("5m") crossed a
    /// boundary; no data changed.
    pub(in crate::shell) relative_times: bool,
    pub(in crate::shell) projects: bool,
    /// The feed's session list was replaced.
    pub(in crate::shell) task_list: bool,
    /// A session's preview, last exchange or turn preview changed.
    pub(in crate::shell) previews: bool,
    /// A turn preview changed.
    pub(in crate::shell) turn_previews: bool,
    /// Sessions whose references are other ones than before.
    pub(in crate::shell) references: HashSet<TaskId>,
    /// Sessions whose references changed or are in another state: asked for,
    /// here, or failed to arrive. Their conversation shows both.
    pub(in crate::shell) reference_states: HashSet<TaskId>,
    /// A path probe answer changed; any transcript or file view may show it.
    pub(in crate::shell) path_probes: bool,
    /// Sessions whose record, runs, live log, approvals or executor changed.
    pub(in crate::shell) tasks: HashSet<TaskId>,
    /// Sessions whose newest run reports a new executor profile.
    pub(in crate::shell) executor_profiles: HashSet<TaskId>,
    /// Sessions whose activity changed, whether or not their row did.
    pub(in crate::shell) activity: HashSet<TaskId>,
    /// A write in flight changed: a send or stop, a provisional or promoted
    /// row, a rename.
    pub(in crate::shell) local: bool,
}

impl SessionChanges {
    /// The lists every session surface reads changed.
    pub(in crate::shell) fn lists(&self) -> bool {
        self.projects || self.task_list || self.local
    }

    pub(in crate::shell) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Nothing but references changed.
    fn only_references(&self) -> bool {
        *self
            == Self {
                references: self.references.clone(),
                reference_states: self.reference_states.clone(),
                ..Self::default()
            }
    }
}

impl gpui::EventEmitter<SessionChanges> for SessionStore {}

impl SessionStore {
    /// Session state for a host whose local paths `canonical` resolves.
    pub(in crate::shell) fn new(canonical: Option<super::project_paths::CanonicalPath>) -> Self {
        Self {
            project_paths: ProjectPaths::new(canonical),
            ..Self::default()
        }
    }

    /// Advances with every change but one to references alone: what is
    /// derived from the store and kept by revision reads none.
    pub(in crate::shell) fn revision(&self) -> u64 {
        self.revision
    }

    pub(in crate::shell) fn backend_projects(&self) -> &[backend_protocol::Project] {
        &self.backend_projects
    }

    pub(in crate::shell) fn project_paths(&self) -> &ProjectPaths {
        &self.project_paths
    }

    /// The feed's sessions, as the backend lists them.
    pub(in crate::shell) fn backend_tasks(&self) -> &Rc<Vec<backend_protocol::Task>> {
        &self.backend_tasks
    }

    pub(in crate::shell) fn session_by_slug(&self, slug: &str) -> Option<TaskId> {
        self.sessions_by_slug.get(slug).copied()
    }

    pub(in crate::shell) fn path_probes(
        &self,
    ) -> &HashMap<(backend_protocol::PathProbeScope, String), Option<backend_protocol::PathProbe>>
    {
        &self.path_probes
    }

    pub(in crate::shell) fn task_runs(&self) -> &HashMap<TaskId, TaskRunsState> {
        &self.task_runs
    }

    /// The held run with `run_id`, from any session.
    pub(in crate::shell) fn run(
        &self,
        run_id: backend_protocol::RunId,
    ) -> Option<&backend_protocol::Run> {
        self.task_runs
            .values()
            .flat_map(|state| state.runs().iter())
            .find(|run| run.id == run_id)
    }

    pub(in crate::shell) fn streaming_run_ids(&self) -> &HashMap<TaskId, backend_protocol::RunId> {
        &self.streaming_run_ids
    }

    pub(in crate::shell) fn approvals(
        &self,
    ) -> &HashMap<TaskId, Vec<backend_protocol::ApprovalRecord>> {
        &self.approvals
    }

    pub(in crate::shell) fn task_previews(&self) -> &HashMap<TaskId, TaskPreview> {
        &self.task_previews
    }

    pub(in crate::shell) fn task_session_previews(
        &self,
    ) -> &HashMap<(TaskId, Uuid), TaskSessionPreviewState> {
        &self.task_session_previews
    }

    pub(in crate::shell) fn task_context_refs(
        &self,
    ) -> &HashMap<TaskId, Vec<backend_protocol::TaskContextRef>> {
        &self.task_context_refs
    }

    pub(in crate::shell) fn task_references(&self) -> &HashMap<TaskId, TaskReferencesState> {
        &self.task_references
    }

    pub(in crate::shell) fn task_last_messages(
        &self,
    ) -> &HashMap<TaskId, backend_protocol::TaskLastMessageResponse> {
        &self.task_last_messages
    }

    pub(in crate::shell) fn task_executor_profiles(&self) -> &HashMap<TaskId, ExecutorProfileId> {
        &self.task_executor_profiles
    }

    /// The writes in flight.
    pub(in crate::shell) fn local(&self) -> &LocalWrites {
        &self.local
    }

    /// The backend project rooted at `path`, in any spelling of that root.
    pub(in crate::shell) fn backend_project_at(
        &self,
        path: &std::path::Path,
    ) -> Option<&backend_protocol::Project> {
        let id = self.project_paths.project_id(path)?;
        self.backend_projects
            .iter()
            .find(|project| project.id == id)
    }

    /// Applies what a feed changed, publishes it, and returns it. Sessions
    /// the feed does not mention keep their records, so derived lists keep
    /// their identity.
    pub(in crate::shell) fn apply_feed(
        &mut self,
        delta: SessionFeedDelta,
        cx: &mut Context<Self>,
    ) -> SessionChanges {
        let changes = self.apply_delta(delta);
        self.publish(&changes, cx);
        changes
    }

    fn apply_delta(&mut self, delta: SessionFeedDelta) -> SessionChanges {
        let mut changes = SessionChanges::default();
        let changed_records = delta
            .tasks
            .as_ref()
            .map(|tasks| changed_records(&self.backend_tasks, tasks));
        // Only a session whose record, runs or live log changed can change
        // what it is doing.
        let activity_before = changed_records
            .iter()
            .flatten()
            .chain(delta.task_runs.keys())
            .chain(delta.streaming_run_ids.keys())
            .map(|id| (*id, self.activity_of(*id)))
            .collect::<HashMap<_, _>>();
        changes.relative_times = delta.relative_times;
        if let Some(projects) = delta.projects {
            self.backend_projects = projects;
            changes.projects = true;
        }
        if let Some(tasks) = delta.tasks {
            changes.tasks = changed_records.unwrap_or_default();
            changes.task_list = true;
            let listed = tasks.iter().map(|task| task.id).collect::<HashSet<_>>();
            let local = &mut self.local;
            let promoted = local.promoted_tasks.len();
            let renamed = local.title_overrides.len();
            local
                .promoted_tasks
                .retain(|task_id, _| !listed.contains(task_id));
            local.title_overrides.retain(|task_id, title| {
                tasks
                    .iter()
                    .find(|task| task.id == *task_id)
                    .is_none_or(|task| task.title != *title)
            });
            if local.promoted_tasks.len() != promoted || local.title_overrides.len() != renamed {
                self.local_revision += 1;
                changes.local = true;
            }
            self.set_backend_tasks(tasks);
        }
        changes.path_probes = !apply_map_delta(&mut self.path_probes, delta.path_probes).is_empty();
        changes
            .tasks
            .extend(apply_map_delta(&mut self.task_runs, delta.task_runs));
        changes.tasks.extend(apply_map_delta(
            &mut self.streaming_run_ids,
            delta.streaming_run_ids,
        ));
        changes
            .tasks
            .extend(apply_map_delta(&mut self.approvals, delta.approvals));
        for (id, state) in &delta.task_references {
            let held = self.task_references.get(id);
            if held != state.as_ref() {
                changes.reference_states.insert(*id);
            }
            if held_references(held) != held_references(state.as_ref()) {
                changes.references.insert(*id);
            }
        }
        apply_map_delta(&mut self.task_references, delta.task_references);
        changes.reference_states.extend(apply_map_delta(
            &mut self.task_context_refs,
            delta.task_context_refs,
        ));
        let profiles = apply_map_delta(
            &mut self.task_executor_profiles,
            delta.task_executor_profiles,
        );
        changes.executor_profiles = profiles
            .iter()
            .copied()
            .filter(|task_id| self.task_executor_profiles.contains_key(task_id))
            .collect();
        changes.tasks.extend(profiles);
        changes.turn_previews =
            !apply_map_delta(&mut self.task_session_previews, delta.task_session_previews)
                .is_empty();
        changes.previews = changes.turn_previews
            | !apply_map_delta(&mut self.task_previews, delta.task_previews).is_empty()
            | !apply_map_delta(&mut self.task_last_messages, delta.task_last_messages).is_empty();
        changes.activity = activity_before
            .into_iter()
            .filter(|(id, before)| self.activity_of(*id) != *before)
            .map(|(id, _)| id)
            .collect();
        changes
    }

    /// Lists `tasks` as the feed's sessions, as a feed carrying them would.
    #[cfg(test)]
    pub(in crate::shell) fn list_tasks(
        &mut self,
        tasks: Vec<backend_protocol::Task>,
        cx: &mut Context<Self>,
    ) -> SessionChanges {
        self.apply_feed(
            SessionFeedDelta {
                tasks: Some(tasks),
                ..SessionFeedDelta::default()
            },
            cx,
        )
    }

    /// Shows `project` before the feed lists it as such: a project this
    /// window opened or created, or one with an edit the backend is saving.
    pub(in crate::shell) fn upsert_project(
        &mut self,
        project: backend_protocol::Project,
        cx: &mut Context<Self>,
    ) {
        match self
            .backend_projects
            .iter_mut()
            .find(|held| held.id == project.id)
        {
            Some(held) if *held == project => return,
            Some(held) => *held = project,
            None => self.backend_projects.push(project),
        }
        self.publish(
            &SessionChanges {
                projects: true,
                ..SessionChanges::default()
            },
            cx,
        );
    }

    /// Edits the writes in flight as one change.
    pub(in crate::shell) fn write_local<R>(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut LocalWrites) -> R,
    ) -> R {
        let result = edit(&mut self.local);
        self.local_revision += 1;
        self.publish(
            &SessionChanges {
                local: true,
                ..SessionChanges::default()
            },
            cx,
        );
        result
    }

    /// Drops the sends of tabs that no longer exist.
    ///
    /// A pending prompt and its optimistic sidebar row are one unit: the send
    /// keeps the row's session running, and only the tab's own run
    /// reconciliation retires it. Closing the tab mid-run removes that
    /// reconciler, so a send left behind here would spin forever while the
    /// conversation already shows the finished turn.
    pub(in crate::shell) fn retain_send_tabs(
        &mut self,
        live_tabs: &HashSet<TabId>,
        cx: &mut Context<Self>,
    ) {
        let gone = |tab_id: &TabId| !live_tabs.contains(tab_id);
        if self.local.pending_prompts.keys().any(gone)
            || self.local.pending_task_rows.keys().any(gone)
        {
            self.write_local(cx, |local| {
                local
                    .pending_prompts
                    .retain(|tab_id, _| live_tabs.contains(tab_id));
                local
                    .pending_task_rows
                    .retain(|tab_id, _| live_tabs.contains(tab_id));
            });
        }
    }

    fn publish(&mut self, changes: &SessionChanges, cx: &mut Context<Self>) {
        if changes.is_empty() {
            return;
        }
        if !changes.only_references() {
            self.revision += 1;
        }
        cx.emit(changes.clone());
    }

    /// Take the cross-project task list and the slug index built from it.
    fn set_backend_tasks(&mut self, tasks: Vec<backend_protocol::Task>) {
        self.sessions_by_slug = tasks
            .iter()
            .filter_map(|task| Some((task.slug.clone()?, task.id)))
            .collect();
        self.backend_tasks = Rc::new(tasks);
    }

    /// The feed's task with `id`, found through an index rather than a scan,
    /// so a list that looks up each of its rows stays linear in its length.
    pub(in crate::shell) fn backend_task(&self, id: TaskId) -> Option<&backend_protocol::Task> {
        let mut positions = self.task_positions.borrow_mut();
        let fresh = positions
            .as_ref()
            .is_some_and(|(feed, _)| Rc::ptr_eq(feed, &self.backend_tasks));
        if !fresh {
            let index = self
                .backend_tasks
                .iter()
                .enumerate()
                .map(|(position, task)| (task.id, position))
                .collect();
            *positions = Some((self.backend_tasks.clone(), index));
        }
        let position = positions.as_ref()?.1.get(&id).copied()?;
        drop(positions);
        self.backend_tasks.get(position)
    }

    /// The feed with optimistic, promoted, and renamed rows applied: the
    /// session list every surface shows.
    pub(in crate::shell) fn display_tasks(&self) -> TaskList {
        let inputs = DisplayInputs {
            feed: SameFeed(self.backend_tasks.clone()),
            local_revision: self.local_revision,
        };
        self.display_tasks.get(inputs, || {
            tasks_with_ui_overlays(
                &self.backend_tasks,
                &self.local.promoted_tasks,
                &self.local.pending_task_rows,
                &self.local.title_overrides,
            )
        })
    }

    /// The row a session shows, with a rename in flight applied: the feed's,
    /// a promoted one, or the provisional row of a send.
    pub(in crate::shell) fn display_task(&self, id: TaskId) -> Option<backend_protocol::Task> {
        let mut task = self.session_row(id).cloned()?;
        if let Some(title) = self.local.title_overrides.get(&id) {
            task.title.clone_from(title);
        }
        Some(task)
    }

    /// What the session listed as `task` is doing. Every surface that shows
    /// a session's activity reads it here.
    pub(in crate::shell) fn activity(&self, task: &backend_protocol::Task) -> SessionActivity {
        let send = self
            .local
            .pending_prompts
            .iter()
            .filter(|(tab_id, pending)| self.send_runs(**tab_id, pending, task.id))
            .min_by_key(|(tab_id, _)| tab_id.as_uuid())
            .and_then(|(tab_id, _)| self.tab_send(*tab_id));
        self.project(Some(task), Some(task.id), send).activity
    }

    fn activity_of(&self, id: TaskId) -> Option<SessionActivity> {
        self.session_row(id).map(|task| self.activity(task))
    }

    /// The session `tab_id` shows (its send's task, else `task_id`), with
    /// the tab's own send or stop in flight.
    pub(in crate::shell) fn tab_projection(
        &self,
        tab_id: TabId,
        task_id: Option<TaskId>,
    ) -> SessionProjection {
        let task_id = self
            .local
            .pending_prompts
            .get(&tab_id)
            .and_then(|pending| pending.task_id)
            .or(task_id);
        let task = task_id.and_then(|id| self.session_row(id));
        self.project(task, task_id, self.tab_send(tab_id))
    }

    fn project(
        &self,
        task: Option<&backend_protocol::Task>,
        task_id: Option<TaskId>,
        send: Option<LocalSend>,
    ) -> SessionProjection {
        project_session(&SessionSignals {
            task,
            runs: task_id
                .and_then(|id| self.task_runs.get(&id))
                .filter(|runs| !runs.loading)
                .map(TaskRunsState::runs),
            streaming_run_id: task_id.and_then(|id| self.streaming_run_ids.get(&id).copied()),
            send,
        })
    }

    /// The tab's send or stop in flight.
    fn tab_send(&self, tab_id: TabId) -> Option<LocalSend> {
        let pending = self.local.pending_prompts.get(&tab_id)?;
        Some(LocalSend {
            request_id: tab_id.as_uuid(),
            run_id: pending.phase.run_id(),
            submitted_at: self
                .local
                .pending_task_rows
                .get(&tab_id)
                .map(|overlay| overlay.submitted_at),
            stopping: pending.phase.is_stopping(),
        })
    }

    /// The row a tab's send runs: its task, or its provisional row while the
    /// backend has not named the task.
    fn send_row(&self, tab_id: TabId, pending: &PendingPromptState) -> Option<TaskId> {
        pending.task_id.or_else(|| {
            self.local
                .pending_task_rows
                .get(&tab_id)
                .map(PendingTaskOverlay::row_id)
        })
    }

    /// Whether a tab's send runs the row `id`: its task's row, or its
    /// provisional row, which stays listed after the create result named the
    /// task until the feed carries that task.
    fn send_runs(&self, tab_id: TabId, pending: &PendingPromptState, id: TaskId) -> bool {
        self.send_row(tab_id, pending) == Some(id)
            || self
                .local
                .pending_task_rows
                .get(&tab_id)
                .is_some_and(|overlay| overlay.task.id == id)
    }

    /// The row a session shows: the feed's, a promoted one, or the
    /// provisional row of a send the backend has not named a task for.
    fn session_row(&self, id: TaskId) -> Option<&backend_protocol::Task> {
        self.backend_task(id)
            .or_else(|| self.local.promoted_tasks.get(&id))
            .or_else(|| {
                self.local
                    .pending_task_rows
                    .values()
                    .find(|overlay| overlay.task.id == id)
                    .map(|overlay| &overlay.task)
            })
    }
}

/// The sessions whose records differ between two lists, including those
/// only one of them holds.
fn changed_records(
    before: &[backend_protocol::Task],
    after: &[backend_protocol::Task],
) -> HashSet<TaskId> {
    let before = before
        .iter()
        .map(|task| (task.id, task))
        .collect::<HashMap<_, _>>();
    let mut changed = after
        .iter()
        .filter(|task| before.get(&task.id) != Some(task))
        .map(|task| task.id)
        .collect::<HashSet<_>>();
    let listed = after.iter().map(|task| task.id).collect::<HashSet<_>>();
    changed.extend(before.keys().filter(|id| !listed.contains(*id)));
    changed
}

/// The references a session is known to have. One not asked yet has none to
/// show, the same as one that relates to nothing.
fn held_references(state: Option<&TaskReferencesState>) -> Option<&TaskReferenceLists> {
    state
        .and_then(TaskReferencesState::current)
        .filter(|lists| !lists.outgoing.is_empty() || !lists.incoming.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task() -> backend_protocol::Task {
        optimistic_new_task_row(
            TabId(Uuid::from_u128(2)),
            backend_protocol::ProjectId::from_uuid(Uuid::from_u128(1)),
            "Fixture session".into(),
            chrono::Utc::now(),
        )
    }

    fn listing(tasks: Vec<backend_protocol::Task>) -> SessionFeedDelta {
        SessionFeedDelta {
            tasks: Some(tasks),
            ..SessionFeedDelta::default()
        }
    }

    /// A store and every change it published.
    fn store(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<SessionStore>, Rc<RefCell<Vec<SessionChanges>>>) {
        let store = cx.new(|_| SessionStore::default());
        let published = Rc::new(RefCell::new(Vec::new()));
        let seen = published.clone();
        cx.update(|cx| {
            cx.subscribe(&store, move |_, changes: &SessionChanges, _| {
                seen.borrow_mut().push(changes.clone());
            })
            .detach();
        });
        (store, published)
    }

    fn apply(
        store: &Entity<SessionStore>,
        delta: SessionFeedDelta,
        cx: &mut gpui::TestAppContext,
    ) -> SessionChanges {
        store.update(cx, |store, cx| store.apply_feed(delta, cx))
    }

    #[gpui::test]
    fn unrelated_feed_updates_preserve_task_projection_identity(cx: &mut gpui::TestAppContext) {
        let (store, _) = store(cx);
        let task = task();
        apply(&store, listing(vec![task.clone()]), cx);
        let (feed, displayed) = store.read_with(cx, |store, _| {
            (store.backend_tasks.clone(), store.display_tasks())
        });
        let previews = SessionFeedDelta {
            task_previews: HashMap::from([(task.id, None)]),
            ..SessionFeedDelta::default()
        };
        for delta in [SessionFeedDelta::default(), previews] {
            // A feed for previews, results or settings carries no task list.
            apply(&store, delta, cx);
            store.read_with(cx, |store, _| {
                assert!(Rc::ptr_eq(&feed, &store.backend_tasks));
                let next = store.display_tasks();
                assert_eq!(displayed.generation, next.generation);
                assert!(Rc::ptr_eq(&displayed.tasks, &next.tasks));
            });
        }
    }

    #[gpui::test]
    fn a_feed_reports_exactly_what_it_changed(cx: &mut gpui::TestAppContext) {
        let (store, published) = store(cx);
        let first = task();
        let mut second = task();
        second.id = TaskId::from_uuid(Uuid::from_u128(7));
        assert_eq!(
            apply(&store, SessionFeedDelta::default(), cx),
            SessionChanges::default()
        );

        let listed = apply(&store, listing(vec![first.clone(), second.clone()]), cx);
        assert!(listed.task_list && listed.lists());
        assert_eq!(listed.tasks, HashSet::from([first.id, second.id]));

        let mut renamed = second.clone();
        renamed.title = "Retitled session".into();
        let run = backend_protocol::RunId::from_uuid(Uuid::from_u128(9));
        let profile: ExecutorProfileId =
            serde_json::from_value(serde_json::json!({"executor": "CODEX"})).unwrap();
        let changes = apply(
            &store,
            SessionFeedDelta {
                tasks: Some(vec![first.clone(), renamed.clone()]),
                streaming_run_ids: HashMap::from([(first.id, Some(run))]),
                task_executor_profiles: HashMap::from([(second.id, Some(profile.clone()))]),
                ..SessionFeedDelta::default()
            },
            cx,
        );
        assert_eq!(
            changes,
            SessionChanges {
                task_list: true,
                tasks: HashSet::from([first.id, second.id]),
                executor_profiles: HashSet::from([second.id]),
                activity: HashSet::from([first.id]),
                ..SessionChanges::default()
            },
            "an attached live log makes its session run"
        );
        store.read_with(cx, |store, _| {
            assert_eq!(store.streaming_run_ids.get(&first.id), Some(&run));
            assert_eq!(store.task_executor_profiles.get(&second.id), Some(&profile));
            assert_eq!(store.backend_task(second.id), Some(&renamed));
        });

        let ended = apply(
            &store,
            SessionFeedDelta {
                streaming_run_ids: HashMap::from([(first.id, None)]),
                task_executor_profiles: HashMap::from([(second.id, None)]),
                task_last_messages: HashMap::from([(first.id, None)]),
                ..SessionFeedDelta::default()
            },
            cx,
        );
        assert_eq!(
            ended,
            SessionChanges {
                previews: true,
                tasks: HashSet::from([first.id, second.id]),
                activity: HashSet::from([first.id]),
                ..SessionChanges::default()
            },
            "a removed profile is no new profile"
        );
        store.read_with(cx, |store, _| assert!(store.streaming_run_ids.is_empty()));

        let removed = apply(&store, listing(vec![first.clone()]), cx);
        assert_eq!(removed.tasks, HashSet::from([second.id]));
        assert_eq!(
            published.borrow().len(),
            4,
            "every change is published, an empty feed is not"
        );
    }

    #[gpui::test]
    fn references_are_reported_apart_and_leave_the_revision(cx: &mut gpui::TestAppContext) {
        let (store, _) = store(cx);
        let id = task().id;
        let revision = store.read_with(cx, |store, _| store.revision());
        let lists = |label: &str| TaskReferenceLists {
            outgoing: vec![serde_json::from_value(serde_json::json!({
                "id": Uuid::from_u128(1),
                "task_id": id,
                "task_session_id": null,
                "task_run_id": null,
                "kind": "session",
                "target_task_id": Uuid::from_u128(2),
                "target_session_id": null,
                "path": null,
                "branch": null,
                "mode": "link",
                "label": label,
                "metadata_json": null,
                "sort_order": 0,
                "created_at": "2026-12-24T00:00:00Z",
                "updated_at": "2026-12-24T00:00:00Z",
            }))
            .unwrap()],
            incoming: Vec::new(),
        };
        let none = TaskReferenceLists {
            outgoing: Vec::new(),
            incoming: Vec::new(),
        };
        // (what arrives, whether the state changed, whether the references did)
        let steps = [
            (Some(TaskReferencesState::Loading(None)), true, false),
            (Some(TaskReferencesState::Ready(none)), true, false),
            (Some(TaskReferencesState::Ready(lists("one"))), true, true),
            (Some(TaskReferencesState::Ready(lists("one"))), false, false),
            (
                Some(TaskReferencesState::Loading(Some(lists("one")))),
                true,
                false,
            ),
            (
                Some(TaskReferencesState::Failed {
                    last_good: Some(lists("one")),
                    error: "offline".into(),
                }),
                true,
                false,
            ),
            (Some(TaskReferencesState::Ready(lists("two"))), true, true),
            (None, true, true),
        ];
        for (step, (state, state_changed, references_changed)) in steps.into_iter().enumerate() {
            let changes = apply(
                &store,
                SessionFeedDelta {
                    task_references: HashMap::from([(id, state)]),
                    ..SessionFeedDelta::default()
                },
                cx,
            );
            let session = |changed: bool| changed.then_some(id).into_iter().collect();
            assert_eq!(
                changes,
                SessionChanges {
                    reference_states: session(state_changed),
                    references: session(references_changed),
                    ..SessionChanges::default()
                },
                "step {step}"
            );
        }
        assert_eq!(store.read_with(cx, |store, _| store.revision()), revision);
    }

    #[gpui::test]
    fn the_revision_advances_with_every_change_and_only_then(cx: &mut gpui::TestAppContext) {
        let (store, published) = store(cx);
        let task = task();
        let revision = |cx: &mut gpui::TestAppContext| store.read_with(cx, |s, _| s.revision());
        let start = revision(cx);
        apply(&store, SessionFeedDelta::default(), cx);
        assert_eq!(revision(cx), start, "an empty feed changes nothing");

        apply(&store, listing(vec![task.clone()]), cx);
        let listed = revision(cx);
        assert!(listed > start);

        let run = backend_protocol::RunId::from_uuid(Uuid::from_u128(9));
        apply(
            &store,
            SessionFeedDelta {
                streaming_run_ids: HashMap::from([(task.id, Some(run))]),
                ..SessionFeedDelta::default()
            },
            cx,
        );
        let streaming = revision(cx);
        assert!(streaming > listed, "a live log changes activity");

        let tab = TabId(Uuid::from_u128(5));
        store.update(cx, |store, cx| {
            store.write_local(cx, |local| {
                local.pending_prompts.insert(
                    tab,
                    PendingPromptState {
                        task_id: Some(task.id),
                        phase: PendingPromptPhase::Creating,
                        restoration: None,
                        retry_queue_item: None,
                    },
                )
            })
        });
        assert!(
            revision(cx) > streaming,
            "a send in flight changes activity"
        );
        assert!(published
            .borrow()
            .last()
            .is_some_and(|changes| changes.local));

        let sent = revision(cx);
        store.update(cx, |store, cx| {
            store.retain_send_tabs(&HashSet::from([tab]), cx)
        });
        assert_eq!(
            revision(cx),
            sent,
            "keeping every live send changes nothing"
        );
        store.update(cx, |store, cx| store.retain_send_tabs(&HashSet::new(), cx));
        assert!(revision(cx) > sent, "a closed tab's send ends");
        store.read_with(cx, |store, _| {
            assert!(store.local.pending_prompts.is_empty())
        });
    }

    #[gpui::test]
    fn a_listed_task_retires_its_promoted_row_and_a_title_it_now_has(
        cx: &mut gpui::TestAppContext,
    ) {
        let (store, _) = store(cx);
        let mut task = task();
        store.update(cx, |store, cx| {
            store.write_local(cx, |local| {
                local.promoted_tasks.insert(task.id, task.clone());
                local.title_overrides.insert(task.id, "Saving".into());
            })
        });
        task.title = "Saving".into();
        let changes = apply(&store, listing(vec![task.clone()]), cx);
        assert!(changes.local, "the displayed list loses its local rows");
        store.read_with(cx, |store, _| {
            assert!(store.local.promoted_tasks.is_empty());
            assert!(store.local.title_overrides.is_empty());
        });
    }

    #[gpui::test]
    fn changed_task_metadata_refreshes_projections_and_slug_lookup(cx: &mut gpui::TestAppContext) {
        let (store, _) = store(cx);
        let mut task = task();
        task.slug = Some("old".into());
        apply(&store, listing(vec![task.clone()]), cx);
        let before = store.read_with(cx, |store, _| store.display_tasks());
        task.title = "Renamed session".into();
        task.slug = Some("new".into());
        apply(&store, listing(vec![task.clone()]), cx);
        store.read_with(cx, |store, _| {
            let after = store.display_tasks();
            assert_ne!(before.generation, after.generation);
            assert_eq!(after.tasks[0], task);
            assert_eq!(store.session_by_slug("old"), None);
            assert_eq!(store.session_by_slug("new"), Some(task.id));
        });
        apply(&store, listing(Vec::new()), cx);
        store.read_with(cx, |store, _| {
            assert!(store.display_tasks().tasks.is_empty());
            assert!(store.sessions_by_slug.is_empty());
        });
    }

    #[gpui::test]
    fn a_rename_in_flight_shows_in_the_displayed_list(cx: &mut gpui::TestAppContext) {
        let (store, _) = store(cx);
        let task = task();
        apply(&store, listing(vec![task.clone()]), cx);
        let before = store.read_with(cx, |store, _| store.display_tasks());
        store.update(cx, |store, cx| {
            store.write_local(cx, |local| {
                local.title_overrides.insert(task.id, "Saving".into());
            })
        });
        store.read_with(cx, |store, _| {
            let after = store.display_tasks();
            assert_ne!(before.generation, after.generation);
            assert_eq!(after.tasks[0].title, "Saving");
            assert_eq!(
                store.display_task(task.id).map(|task| task.title),
                Some("Saving".into())
            );
        });
    }

    #[gpui::test]
    fn tasks_are_found_by_id_in_the_current_feed(cx: &mut gpui::TestAppContext) {
        let (store, _) = store(cx);
        let first = task();
        let mut second = task();
        second.id = TaskId::from_uuid(Uuid::from_u128(7));
        apply(&store, listing(vec![first.clone(), second.clone()]), cx);
        store.read_with(cx, |store, _| {
            assert_eq!(store.backend_task(second.id), Some(&second));
            assert_eq!(store.backend_task(first.id), Some(&first));
        });

        // A replaced feed is indexed again.
        apply(&store, listing(vec![second.clone()]), cx);
        store.read_with(cx, |store, _| {
            assert_eq!(store.backend_task(first.id), None);
            assert_eq!(store.backend_task(second.id), Some(&second));
        });
    }
}
