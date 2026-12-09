use super::super::*;

/// A feed and where each of its tasks sits in it.
type TaskPositions = (Rc<Vec<backend_protocol::Task>>, HashMap<TaskId, usize>);

#[derive(Default)]
pub(in crate::shell) struct SessionState {
    pub(in crate::shell) backend_projects: Vec<backend_protocol::Project>,
    pub(in crate::shell) project_paths: ProjectPaths,
    /// The task feed. It is replaced as a whole, never edited in place, so
    /// derived lists can recognize it by identity.
    pub(in crate::shell) backend_tasks: Rc<Vec<backend_protocol::Task>>,
    /// Position of each task in `backend_tasks`, built on the first lookup
    /// after the feed changes. It holds the feed it indexes, so an in-place
    /// edit through `Rc::make_mut` copies the feed and the index rebuilds.
    task_positions: RefCell<Option<TaskPositions>>,
    display_tasks: TaskListMemo<DisplayInputs>,
    /// Every known session addressable by the slug agents write in prose.
    pub(in crate::shell) sessions_by_slug: HashMap<String, TaskId>,
    pub(in crate::shell) path_probes:
        HashMap<(backend_protocol::PathProbeScope, String), Option<backend_protocol::PathProbe>>,
    pub(in crate::shell) pending_task_rows: HashMap<TabId, PendingTaskOverlay>,
    pub(in crate::shell) promoted_tasks: HashMap<TaskId, backend_protocol::Task>,
    pub(in crate::shell) open_project_tabs: Vec<crate::open_projects::OpenProjectTab>,
    pub(in crate::shell) task_previews: HashMap<TaskId, TaskPreview>,
    pub(in crate::shell) task_session_previews: HashMap<(TaskId, Uuid), TaskSessionPreviewState>,
    pub(in crate::shell) pending_prompts: HashMap<TabId, PendingPromptState>,
    pub(in crate::shell) prompt_queues: HashMap<PromptQueueKey, PromptQueueItem>,
    pub(in crate::shell) blocked_prompt_queues: HashSet<PromptQueueKey>,
    pub(in crate::shell) send_now_prompt_items: HashMap<Uuid, SendNowPromptItem>,
    pub(in crate::shell) prompt_errors: HashMap<TabId, String>,
    pub(in crate::shell) session_queue_ui: SessionQueueUi,
    pub(in crate::shell) task_runs: HashMap<TaskId, TaskRunsState>,
    /// Live log ownership is independent from the task-runs DB projection.
    /// It keeps Stop, shimmer, and sidebar activity correct through a stale
    /// terminal patch until the log protocol actually finishes the turn.
    pub(in crate::shell) streaming_run_ids: HashMap<TaskId, backend_protocol::RunId>,
    pub(in crate::shell) active_task_drafts: Option<TaskDraftsState>,
    pub(in crate::shell) approvals: HashMap<TaskId, Vec<backend_protocol::ApprovalRecord>>,
    pub(in crate::shell) approval_flows: HashMap<String, QuestionFlow>,
    pub(in crate::shell) approval_other_inputs: HashMap<String, Entity<PromptInput>>,
    pub(in crate::shell) approval_submitting: HashSet<String>,
    pub(in crate::shell) approval_completed: HashSet<String>,
    pub(in crate::shell) approval_errors: HashMap<String, String>,
    pub(in crate::shell) approval_question_heights: HashMap<(String, usize), f32>,
    pub(in crate::shell) approval_question_transitions: HashMap<String, ApprovalQuestionTransition>,
    pub(in crate::shell) approval_question_transition_generation: u64,
    pub(in crate::shell) approval_selection_transitions:
        HashMap<(String, usize), ApprovalSelectionBoundaryTransition>,
    pub(in crate::shell) approval_selection_transition_generation: u64,
    pub(in crate::shell) approval_control_geometries: HashMap<String, ApprovalRowGeometry>,
    pub(in crate::shell) approval_focus_subscriptions:
        HashMap<String, (FocusHandle, Vec<Subscription>)>,
    pub(in crate::shell) approval_row_geometries:
        HashMap<(String, usize, usize), ApprovalRowGeometry>,
    pub(in crate::shell) approval_hover_transitions:
        HashMap<(String, usize), ApprovalHoverTransition>,
    pub(in crate::shell) approval_hover_transition_generation: u64,
    pub(in crate::shell) title_edit_inputs: HashMap<TaskId, Entity<PromptInput>>,
    pub(in crate::shell) title_focus_out_subscriptions: HashMap<TaskId, Subscription>,
    pub(in crate::shell) title_editing: Option<TaskId>,
    pub(in crate::shell) title_saves: HashMap<TaskId, String>,
    pub(in crate::shell) title_overrides: HashMap<TaskId, String>,
    pub(in crate::shell) title_save_errors: HashMap<TaskId, String>,
    pub(in crate::shell) general_chat_pending: bool,
    pub(in crate::shell) nav: Vec<NavProject>,
    pub(in crate::shell) active_task: Option<TaskId>,
}

impl SessionState {
    /// Session state for a host whose local paths `canonical` resolves.
    pub(in crate::shell) fn new(canonical: Option<super::project_paths::CanonicalPath>) -> Self {
        Self {
            project_paths: ProjectPaths::new(canonical),
            ..Self::default()
        }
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

    /// Take the cross-project task list and the slug index built from it.
    pub(in crate::shell) fn set_backend_tasks(&mut self, tasks: Vec<backend_protocol::Task>) {
        // Other feed channels repeat these records. Preserve the allocation
        // that keys derived lists unless task data actually changed.
        if self.backend_tasks.as_ref() == &tasks {
            return;
        }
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
            promoted_tasks: self.promoted_tasks.clone(),
            pending_task_rows: self.pending_task_rows.clone(),
            title_overrides: self.title_overrides.clone(),
        };
        self.display_tasks.get(inputs, || {
            tasks_with_ui_overlays(
                &self.backend_tasks,
                &self.promoted_tasks,
                &self.pending_task_rows,
                &self.title_overrides,
            )
        })
    }

    /// Drop the prompt state of tabs that no longer exist.
    ///
    /// A pending prompt and its optimistic sidebar row are one unit: the row
    /// carries a synthetic `active_session_id` that makes the session read as
    /// running, and only the tab's own run reconciliation retires it. Closing
    /// the tab mid-run removes that reconciler, so a row left behind here
    /// spins forever while the conversation already shows the finished turn.
    pub(in crate::shell) fn retain_pending_prompt_tabs(&mut self, live_tabs: &HashSet<TabId>) {
        self.pending_prompts
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.pending_task_rows
            .retain(|tab_id, _| live_tabs.contains(tab_id));
    }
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

    #[test]
    fn unrelated_feed_updates_preserve_task_projection_identity() {
        let mut state = SessionState::default();
        let task = task();
        state.set_backend_tasks(vec![task.clone()]);
        let feed = state.backend_tasks.clone();
        let displayed = state.display_tasks();
        for _ in 0..360 {
            // References, previews and status replies carry the same tasks.
            state.set_backend_tasks(vec![task.clone()]);
            assert!(Rc::ptr_eq(&feed, &state.backend_tasks));
            let next = state.display_tasks();
            assert_eq!(displayed.generation, next.generation);
            assert!(Rc::ptr_eq(&displayed.tasks, &next.tasks));
        }
    }

    #[test]
    fn changed_task_metadata_refreshes_projections_and_slug_lookup() {
        let mut state = SessionState::default();
        let mut task = task();
        task.slug = Some("old".into());
        state.set_backend_tasks(vec![task.clone()]);
        let before = state.display_tasks();
        task.title = "Renamed session".into();
        task.slug = Some("new".into());
        state.set_backend_tasks(vec![task.clone()]);
        let after = state.display_tasks();
        assert_ne!(before.generation, after.generation);
        assert_eq!(after.tasks[0], task);
        assert!(!state.sessions_by_slug.contains_key("old"));
        assert_eq!(state.sessions_by_slug.get("new"), Some(&task.id));
        state.set_backend_tasks(Vec::new());
        assert!(state.display_tasks().tasks.is_empty());
        assert!(state.sessions_by_slug.is_empty());
    }

    #[test]
    fn tasks_are_found_by_id_in_the_current_feed() {
        let mut state = SessionState::default();
        let first = task();
        let mut second = task();
        second.id = TaskId::from_uuid(Uuid::from_u128(7));
        state.set_backend_tasks(vec![first.clone(), second.clone()]);
        assert_eq!(state.backend_task(second.id), Some(&second));
        assert_eq!(state.backend_task(first.id), Some(&first));

        // A replaced feed is indexed again.
        state.set_backend_tasks(vec![second.clone()]);
        assert_eq!(state.backend_task(first.id), None);
        assert_eq!(state.backend_task(second.id), Some(&second));

        // So is one edited in place.
        Rc::make_mut(&mut state.backend_tasks).insert(0, first.clone());
        assert_eq!(state.backend_task(first.id), Some(&first));
        assert_eq!(state.backend_task(second.id), Some(&second));
    }
}
