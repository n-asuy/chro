//! Tab-scoped conversation rendering and interaction state.

use super::super::*;
use super::svg_preview::DiagramKind;

/// The inline text element id and byte range of the link under the pointer.
pub(super) type HoveredLink = Rc<RefCell<Option<(SharedString, Range<usize>)>>>;

/// An explicit session scope while rendering Markdown outside a session tab.
/// The guard restores its caller's scope so nested blocks and adjacent
/// previews cannot inherit a different session's worktree.
#[derive(Default)]
pub(in crate::shell) struct MarkdownPathScope(Cell<Option<backend_protocol::PathProbeScope>>);

impl MarkdownPathScope {
    pub(super) fn get(&self) -> Option<backend_protocol::PathProbeScope> {
        self.0.get()
    }

    pub(super) fn enter(
        &self,
        scope: backend_protocol::PathProbeScope,
    ) -> MarkdownPathScopeGuard<'_> {
        MarkdownPathScopeGuard {
            scope: self,
            previous: self.0.replace(Some(scope)),
        }
    }
}

pub(super) struct MarkdownPathScopeGuard<'a> {
    scope: &'a MarkdownPathScope,
    previous: Option<backend_protocol::PathProbeScope>,
}

impl Drop for MarkdownPathScopeGuard<'_> {
    fn drop(&mut self) {
        self.scope.0.set(self.previous);
    }
}

/// How long the pointer rests on an attached image before its preview opens.
pub(in crate::shell) const IMAGE_PREVIEW_DELAY: Duration = Duration::from_millis(150);

/// The attached-image preview under the pointer. A hover arms the preview and
/// it opens only if the same hover is still current once the delay elapses,
/// so sweeping across a row of pills never flashes previews open.
#[derive(Default)]
pub(in crate::shell) struct ImagePreviewHover {
    armed: Option<(String, u64)>,
    visible: Option<String>,
    generation: u64,
}

impl ImagePreviewHover {
    /// Arms the preview of `key` and returns the generation to open it with.
    pub(in crate::shell) fn arm(&mut self, key: String) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.armed = Some((key, self.generation));
        self.visible = None;
        self.generation
    }

    /// Opens the armed preview if no later hover replaced it. Reports whether
    /// the visible preview changed.
    pub(in crate::shell) fn open(&mut self, generation: u64) -> bool {
        match &self.armed {
            Some((key, armed)) if *armed == generation => {
                self.visible = Some(key.clone());
                true
            }
            _ => false,
        }
    }

    /// Closes the preview of `key` when the pointer leaves it. Reports whether
    /// anything changed.
    pub(in crate::shell) fn leave(&mut self, key: &str) -> bool {
        if self.armed.as_ref().is_none_or(|(armed, _)| armed != key) {
            return false;
        }
        self.armed = None;
        self.visible.take().is_some()
    }

    pub(in crate::shell) fn visible(&self) -> Option<&str> {
        self.visible.as_deref()
    }
}

#[derive(Clone, Copy)]
pub(in crate::shell) struct SavedSessionScroll {
    pub offset: ListOffset,
    pub following: bool,
    pub history_limit: usize,
}

thread_local! {
    static SESSION_SCROLL: RefCell<HashMap<TaskId, SavedSessionScroll>> = RefCell::new(HashMap::new());
}

pub(in crate::shell) fn save_session_scroll(task: TaskId, scroll: SavedSessionScroll) {
    SESSION_SCROLL.with(|cache| {
        cache.borrow_mut().insert(task, scroll);
    });
}

pub(in crate::shell) fn saved_session_scroll(task: TaskId) -> Option<SavedSessionScroll> {
    SESSION_SCROLL.with(|cache| cache.borrow().get(&task).copied())
}

#[derive(Default)]
pub(in crate::shell) struct WorkDisclosure {
    collapsed: HashSet<String>,
    // Once the final snapshot is pinned the timeline starts folded. Its
    // disclosure is independent of the running section and live approvals.
    pinned_open: HashSet<String>,
    observed_approvals: HashSet<String>,
    automatically_expanded: HashSet<String>,
}

impl WorkDisclosure {
    pub(super) fn pinned_open(&self, key: &str) -> bool {
        self.pinned_open.contains(key)
    }

    pub(super) fn set_pinned_open(&mut self, key: &str, open: bool) -> bool {
        if open {
            self.pinned_open.insert(key.to_owned())
        } else {
            self.pinned_open.remove(key)
        }
    }

    pub(in crate::shell) fn expanded(&mut self, key: &str, awaiting_approval: bool) -> bool {
        if awaiting_approval && self.observed_approvals.insert(key.to_string()) {
            self.automatically_expanded.insert(key.to_string());
        }
        self.automatically_expanded.contains(key) || !self.collapsed.contains(key)
    }
    pub(in crate::shell) fn set(&mut self, key: &str, expanded: bool) -> bool {
        let automatic = self.automatically_expanded.remove(key);
        let changed = if expanded {
            self.collapsed.remove(key)
        } else {
            self.collapsed.insert(key.to_string())
        };
        changed || automatic
    }
}

/// Owns GPUI state whose lifetime follows a workspace tab.
///
/// Keeping every tab-keyed conversation cache in one registry gives tab
/// closure a single cleanup boundary. Task-scoped transcript data deliberately
/// lives in `ConversationModel` because closing one view must not discard data
/// still used by another view of the same task.
#[derive(Default)]
pub(in crate::shell) struct ConversationViewState {
    pub(in crate::shell) select_all_message_scope: Cell<bool>,
    pub(super) markdown_path_scope: MarkdownPathScope,
    pub(super) list_states: RefCell<HashMap<TabId, ListState>>,
    pub(super) anchored_list_states: RefCell<HashMap<TabId, ListState>>,
    /// The exact rows represented by both lists' retained measurements.
    pub(super) list_rows: RefCell<HashMap<TabId, Arc<Vec<RichConversationRow>>>>,
    pub(super) list_views: RefCell<HashMap<TabId, Entity<ConversationListView>>>,
    pub(super) message_nav_views: RefCell<HashMap<TabId, Entity<ConversationMessageNavView>>>,
    pub(super) row_projections: RefCell<HashMap<TabId, ConversationRowProjection>>,
    /// How many times a tab's rows were projected from its entries; the
    /// performance reports and tests watch that unrelated data leaves it.
    pub(in crate::shell) row_projection_builds: Cell<u64>,
    pub(super) entry_projections: RefCell<HashMap<TabId, chat_view::ConversationProjection>>,
    pub(super) markdown_cache: RefCell<HashMap<u64, Arc<ConversationMarkdownDocument>>>,
    pub(super) message_markdown_cache: RefCell<HashMap<String, Arc<ConversationMarkdownDocument>>>,
    pub(super) message_markdown_cache_order: RefCell<VecDeque<String>>,
    /// Width of the Markdown column the conversation list laid out last frame,
    /// which the pixel-sized parts of a message (table columns) are fitted to.
    pub(super) markdown_widths: RefCell<HashMap<TabId, f32>>,
    pub(super) follow_bottom: HashMap<TabId, bool>,
    pub(super) pending_scroll_restore: RefCell<HashMap<TabId, SavedSessionScroll>>,
    /// Tabs the reader just switched to, held on their newest prompt until the
    /// initial history replay settles or the reader scrolls.
    pub(super) latest_prompt_landing: HashSet<TabId>,
    pub(super) anchored_tabs: HashSet<TabId>,
    pub(super) find: HashMap<TabId, ConversationFindState>,
    pub(super) find_inputs: HashMap<TabId, Entity<PromptInput>>,
    pub(super) selections: HashMap<TabId, ConversationSelection>,
    pub(super) selection_registries: RefCell<HashMap<TabId, SharedSelectionRegistry>>,
    /// The tab whose selection head follows the pointer until mouse up.
    pub(super) selection_drag: Option<TabId>,
    /// The transcript context menu, if one is open. At most one is, and it
    /// belongs to the tab whose text it acts on.
    pub(in crate::shell) context_menu: Option<ConversationContextMenu>,
    /// The transcript link under the pointer: the inline text's element id and
    /// the link's byte range. Only that link shows a pointer and an underline,
    /// the rest of its line keeps the text cursor.
    pub(super) hovered_link: HoveredLink,
    pub(super) history_run_limits: HashMap<TabId, usize>,
    pub(super) history_anchors: HashMap<TabId, ConversationHistoryAnchor>,
    /// Activity clusters the reader closed. Clusters start open, matching the
    /// reference transcript, so membership records the exception.
    pub(in crate::shell) work_disclosure: RefCell<WorkDisclosure>,
    pub(in crate::shell) measured_thinking_details: HashMap<String, f32>,
    pub(in crate::shell) measured_thinking_steps: HashMap<String, f32>,
    pub(in crate::shell) thinking_focus_handles: RefCell<HashMap<String, FocusHandle>>,
    pub(in crate::shell) sidebar_session_focus_handles: RefCell<HashMap<TaskId, FocusHandle>>,
    pub(in crate::shell) sidebar_fold_focus_handles: RefCell<HashMap<SidebarFoldKey, FocusHandle>>,
    pub(in crate::shell) session_mention_focus: RefCell<HashMap<String, FocusHandle>>,
    pub(in crate::shell) thinking_disclosure_transitions:
        HashMap<String, ThinkingDisclosureTransition>,
    pub(in crate::shell) thinking_disclosure_transition_generation: u64,
    pub(super) plan_flash: Option<(TabId, String, u64)>,
    pub(super) plan_jump: Option<usize>,
    pub(super) plan_generation: u64,
    pub(in crate::shell) expanded_step_entries: HashSet<String>,
    pub(in crate::shell) collapsed_step_entries: HashSet<String>,
    // Cache syntax only. Existence changes independently of message text.
    pub(super) svg_mentions: RefCell<HashMap<String, Vec<String>>>,
    pub(super) diagram_raw_blocks: HashSet<String>,
    pub(super) diagram_render_cache:
        RefCell<HashMap<(String, DiagramKind), Result<MermaidDiagram, String>>>,
    pub(super) diagram_render_pending: RefCell<HashSet<(String, DiagramKind)>>,
    pub(super) diagram_active_renders: Cell<usize>,
    pub(in crate::shell) expanded_svg: Option<super::svg_preview::Modal>,
    pub(in crate::shell) expanded_mermaid: Option<ExpandedMermaidState>,
    /// The transcript's type scale, which View > Zoom steps.
    pub(in crate::shell) scale: crate::pane_zoom::ConversationScale,
    pub(in crate::shell) expanded_long_messages: HashSet<String>,
    pub(in crate::shell) measured_long_messages: HashMap<String, f32>,
    pub(in crate::shell) copied_messages: HashMap<String, u64>,
    pub(in crate::shell) copied_message_generation: u64,
    pub(in crate::shell) hovered_message_actions: HashSet<String>,
    pub(in crate::shell) message_action_transitions: HashMap<String, MessageActionTransition>,
    pub(in crate::shell) message_action_transition_generation: u64,
    pub(in crate::shell) image_preview: ImagePreviewHover,
    /// Tables, and their action pills, under the pointer.
    pub(in crate::shell) hovered_tables: HashSet<String>,
    /// The expanded table, if one is open, and the tab it belongs to.
    pub(in crate::shell) table_modal: Option<(TabId, Entity<super::TableModal>)>,
    /// Tool results the reader switched to their raw JSON.
    pub(in crate::shell) raw_tool_results: HashSet<String>,
    /// Tool result tables the reader unfolded past their first rows.
    pub(in crate::shell) expanded_tool_results: HashSet<String>,
    /// Which resolved approval held which tool call, per task.
    pub(in crate::shell) decision_pairs: RefCell<HashMap<TaskId, super::DecisionPairs>>,
}

impl ConversationViewState {
    pub(in crate::shell) fn for_each_list_state(&self, mut visit: impl FnMut(&ListState)) {
        for state in self.list_states.borrow().values() {
            visit(state);
        }
        for state in self.anchored_list_states.borrow().values() {
            visit(state);
        }
    }

    pub(in crate::shell) fn clear_selections(&mut self) {
        self.selections.clear();
        self.selection_drag = None;
    }

    pub(in crate::shell) fn invalidate_row_projections(&self) {
        self.row_projections.borrow_mut().clear();
    }

    /// Projects the rows of `tab` again on their next read.
    pub(in crate::shell) fn invalidate_row_projection(&self, tab: TabId) {
        self.row_projections.borrow_mut().remove(&tab);
    }

    pub(in crate::shell) fn retain_tabs(&mut self, live_tabs: &HashSet<TabId>) {
        self.entry_projections
            .borrow_mut()
            .retain(|tab, _| live_tabs.contains(tab));
        self.pending_scroll_restore
            .borrow_mut()
            .retain(|tab, _| live_tabs.contains(tab));
        self.list_states
            .borrow_mut()
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.anchored_list_states
            .borrow_mut()
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.list_rows
            .borrow_mut()
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.list_views
            .borrow_mut()
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.message_nav_views
            .borrow_mut()
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.row_projections
            .borrow_mut()
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.markdown_widths
            .borrow_mut()
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.follow_bottom
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.anchored_tabs
            .retain(|tab_id| live_tabs.contains(tab_id));
        self.latest_prompt_landing
            .retain(|tab_id| live_tabs.contains(tab_id));
        self.find_inputs
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.selections
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.selection_registries
            .borrow_mut()
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        if self
            .selection_drag
            .is_some_and(|tab_id| !live_tabs.contains(&tab_id))
        {
            self.selection_drag = None;
        }
        if self
            .context_menu
            .is_some_and(|menu| !live_tabs.contains(&menu.tab_id))
        {
            self.context_menu = None;
        }
        self.history_run_limits
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.history_anchors
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.find.retain(|tab_id, _| live_tabs.contains(tab_id));
        if self
            .expanded_svg
            .as_ref()
            .is_some_and(|modal| !live_tabs.contains(&modal.tab_id))
        {
            self.expanded_svg = None;
        }
        if self
            .table_modal
            .as_ref()
            .is_some_and(|(tab_id, _)| !live_tabs.contains(tab_id))
        {
            self.table_modal = None;
        }
    }

    /// Whether the tab's find bar is open.
    pub(in crate::shell) fn find_open(&self, tab_id: TabId) -> bool {
        self.find.get(&tab_id).is_some_and(|state| state.open)
    }

    pub(in crate::shell) fn deactivate_find_except(&mut self, active_tab: Option<TabId>) {
        for (tab_id, state) in &mut self.find {
            if Some(*tab_id) != active_tab {
                state.open = false;
            }
        }
    }

    pub(in crate::shell) fn composing_find_input(&self, window: &Window, cx: &App) -> bool {
        self.find_inputs.values().any(|input| {
            input.read(cx).focus_handle().is_focused(window) && input.read(cx).is_composing()
        })
    }

    pub(in crate::shell) fn any_find_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.find_inputs
            .values()
            .any(|input| input.read(cx).focus_handle().is_focused(window))
    }

    pub(in crate::shell) fn focused_find_tab(&self, window: &Window, cx: &App) -> Option<TabId> {
        self.find_inputs.iter().find_map(|(tab_id, input)| {
            input
                .read(cx)
                .focus_handle()
                .is_focused(window)
                .then_some(*tab_id)
        })
    }

    pub(in crate::shell) fn ensure_find_state(&mut self, tab_id: TabId) {
        self.find.entry(tab_id).or_default();
    }

    pub(in crate::shell) fn has_find_input(&self, tab_id: TabId) -> bool {
        self.find_inputs.contains_key(&tab_id)
    }

    pub(in crate::shell) fn insert_find_input(
        &mut self,
        tab_id: TabId,
        input: Entity<PromptInput>,
    ) {
        self.find_inputs.insert(tab_id, input);
    }

    pub(in crate::shell) fn ensure_follow_bottom(&mut self, tab_id: TabId) {
        self.follow_bottom.entry(tab_id).or_insert(true);
    }

    /// Only one tab holds a selection at a time, like one focused document.
    pub(in crate::shell) fn set_selection(
        &mut self,
        tab_id: TabId,
        selection: Option<ConversationSelection>,
    ) {
        self.selections.clear();
        if let Some(selection) = selection {
            self.selections.insert(tab_id, selection);
        }
    }

    pub(in crate::shell) fn selection(&self, tab_id: TabId) -> Option<ConversationSelection> {
        self.selections.get(&tab_id).copied()
    }

    pub(in crate::shell) fn has_selection(&self, tab_id: TabId) -> bool {
        self.selection(tab_id)
            .is_some_and(|selection| !selection.is_empty())
    }

    pub(in crate::shell) fn set_markdown_width(&self, tab_id: TabId, width: f32) {
        self.markdown_widths.borrow_mut().insert(tab_id, width);
    }

    /// Width a message's Markdown is laid out in. Before the conversation list
    /// has been measured this is the widest the column can get, so a table
    /// starts at its full size rather than growing into place.
    pub(in crate::shell) fn markdown_width(&self, tab_id: TabId) -> f32 {
        self.markdown_widths
            .borrow()
            .get(&tab_id)
            .copied()
            .unwrap_or(MARKDOWN_MAX_WIDTH)
    }

    pub(in crate::shell) fn selection_registry(&self, tab_id: TabId) -> SharedSelectionRegistry {
        self.selection_registries
            .borrow_mut()
            .entry(tab_id)
            .or_default()
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_path_scope_follows_each_task_and_restores_the_outer_context() {
        let scope = MarkdownPathScope::default();
        let first = backend_protocol::PathProbeScope::Task(TaskId(uuid::Uuid::from_u128(342)));
        let second = backend_protocol::PathProbeScope::Task(TaskId(uuid::Uuid::from_u128(343)));
        assert_eq!(scope.get(), None);
        {
            let _first = scope.enter(first);
            assert_eq!(scope.get(), Some(first));
            {
                let _second = scope.enter(second);
                assert_eq!(scope.get(), Some(second));
            }
            assert_eq!(scope.get(), Some(first));
        }
        assert_eq!(scope.get(), None);
    }

    #[test]
    fn ses_39_approval_opens_once_then_respects_the_reader_and_keeps_its_state() {
        let mut state = WorkDisclosure::default();
        state.set("first", false);
        assert!(state.expanded("first", true));
        state.set("first", false);
        assert!(!state.expanded("first", true));
        assert!(!state.expanded("first", false));
        state.set("second", false);
        assert!(state.expanded("second", true));
        assert!(state.expanded("second", false));
    }

    #[test]
    fn native_surface_focus_clears_page_selection_and_stops_its_drag() {
        let tab = TabId::new();
        let mut state = ConversationViewState::default();
        state.set_selection(tab, Some(ConversationSelection::All));
        state.selection_drag = Some(tab);
        state.clear_selections();
        assert!(!state.has_selection(tab));
        assert!(state.selection_drag.is_none());
    }

    #[test]
    fn scroll_cache_uses_session_identity_after_a_tab_is_pruned() {
        let task = TaskId::from_uuid(Uuid::from_u128(707));
        save_session_scroll(
            task,
            SavedSessionScroll {
                offset: ListOffset {
                    item_ix: 8,
                    offset_in_item: px(13.0),
                },
                following: false,
                history_limit: 6,
            },
        );
        ConversationViewState::default().retain_tabs(&HashSet::new());
        let restored = saved_session_scroll(task).unwrap();
        assert_eq!(restored.offset.item_ix, 8);
        assert_eq!(restored.offset.offset_in_item, px(13.0));
        assert!(!restored.following);
        assert_eq!(restored.history_limit, 6);
    }

    #[test]
    fn an_image_preview_opens_only_for_the_hover_still_current_after_the_delay() {
        let mut hover = ImagePreviewHover::default();
        let first = hover.arm("a".into());
        let second = hover.arm("b".into());
        assert!(!hover.open(first), "a superseded hover never opens");
        assert_eq!(hover.visible(), None);
        assert!(hover.open(second));
        assert_eq!(hover.visible(), Some("b"));
    }

    #[test]
    fn leaving_closes_only_the_preview_being_left() {
        let mut hover = ImagePreviewHover::default();
        let generation = hover.arm("a".into());
        hover.open(generation);
        assert!(!hover.leave("b"));
        assert_eq!(hover.visible(), Some("a"));
        assert!(hover.leave("a"));
        assert_eq!(hover.visible(), None);
        assert!(!hover.open(generation), "a left hover cannot reopen");
    }

    #[test]
    fn retaining_live_tabs_removes_all_closed_tab_interaction_state() {
        let live = TabId(Uuid::from_u128(1));
        let closed = TabId(Uuid::from_u128(2));
        let mut state = ConversationViewState::default();

        for tab_id in [live, closed] {
            state
                .list_rows
                .borrow_mut()
                .insert(tab_id, Arc::new(Vec::new()));
            state.follow_bottom.insert(tab_id, true);
            state.anchored_tabs.insert(tab_id);
            state.latest_prompt_landing.insert(tab_id);
            state.find.insert(tab_id, ConversationFindState::default());
            state.selections.insert(tab_id, ConversationSelection::All);
            state.selection_registry(tab_id);
            state.context_menu = Some(ConversationContextMenu {
                tab_id,
                position: gpui::point(px(4.0), px(8.0)),
                has_selection: true,
            });
            state.history_run_limits.insert(tab_id, 3);
            state.history_anchors.insert(
                tab_id,
                ConversationHistoryAnchor {
                    scroll_top: ListOffset {
                        item_ix: 4,
                        offset_in_item: px(2.0),
                    },
                    previous_total: 10,
                },
            );
        }

        state.retain_tabs(&HashSet::from([live]));

        assert!(state.list_rows.borrow().contains_key(&live));
        assert!(!state.list_rows.borrow().contains_key(&closed));
        assert!(!state.follow_bottom.contains_key(&closed));
        assert!(!state.anchored_tabs.contains(&closed));
        assert!(!state.latest_prompt_landing.contains(&closed));
        assert!(!state.find.contains_key(&closed));
        assert!(!state.selections.contains_key(&closed));
        assert!(!state.selection_registries.borrow().contains_key(&closed));
        assert!(
            state.context_menu.is_none(),
            "a context menu must not outlive the tab whose text it copies"
        );
        assert!(!state.history_run_limits.contains_key(&closed));
        assert!(
            !state.history_anchors.contains_key(&closed),
            "history anchors must not outlive their tab"
        );
    }
}
