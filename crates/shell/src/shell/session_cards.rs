//! Reusable session cards for the inbox and compact desktop surfaces.
use super::*;
use crate::inbox::{InboxPager, InboxSession, SessionState};
use gpui::FontWeight;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::shell) enum SessionCardTarget {
    Session(TaskId),
    NewSession(backend_protocol::ProjectId),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell) enum CardCover {
    Help,
    Picker,
}
pub(in crate::shell) struct CardSurface {
    pub tab: Tab,
    pub target: SessionCardTarget,
    pub cover: Option<CardCover>,
}
#[derive(Default)]
pub(in crate::shell) struct SessionCards {
    pub surfaces: HashMap<(String, SessionCardTarget), CardSurface>,
    pub active_card: Option<TabId>,
    pub side_panel: super::edge_side_panel::EdgeSidePanel,
    inbox_indicator: InboxProjection,
    inbox_pager: InboxProjection,
}

#[derive(Default)]
struct InboxProjection {
    last: RefCell<Option<InboxProjectionSnapshot>>,
}

struct InboxProjectionSnapshot {
    tasks: Rc<Vec<backend_protocol::Task>>,
    /// The session store's activity fingerprint the states were read at.
    activities: u64,
    viewed: Option<serde_json::Value>,
    quiet: HashSet<TaskId>,
    sessions: Rc<Vec<InboxSession>>,
}

impl InboxProjection {
    fn get(
        &self,
        tasks: &Rc<Vec<backend_protocol::Task>>,
        activities: u64,
        viewed: Option<&serde_json::Value>,
        quiet: &HashSet<TaskId>,
        derive: impl FnOnce() -> Vec<InboxSession>,
    ) -> Rc<Vec<InboxSession>> {
        if let Some(last) = self.last.borrow().as_ref() {
            if Rc::ptr_eq(&last.tasks, tasks)
                && last.activities == activities
                && last.viewed.as_ref() == viewed
                && &last.quiet == quiet
            {
                return last.sessions.clone();
            }
        }
        let sessions = Rc::new(derive());
        *self.last.borrow_mut() = Some(InboxProjectionSnapshot {
            tasks: tasks.clone(),
            activities,
            viewed: viewed.cloned(),
            quiet: quiet.clone(),
            sessions: sessions.clone(),
        });
        sessions
    }
}

#[cfg(test)]
mod projection_tests {
    use super::*;

    #[test]
    fn pointer_frames_reuse_inbox_attention_without_revisiting_sessions() {
        let projection = InboxProjection::default();
        let tasks = Rc::new(Vec::new());
        let quiet = HashSet::new();
        let visits = Cell::new(0);
        let first = projection.get(&tasks, 0, None, &quiet, || {
            visits.set(visits.get() + 1);
            Vec::new()
        });
        for _ in 0..360 {
            let next = projection.get(&tasks, 0, None, &quiet, || {
                visits.set(visits.get() + 1);
                Vec::new()
            });
            assert!(Rc::ptr_eq(&first, &next));
        }
        assert_eq!(visits.get(), 1);
    }

    #[test]
    fn inbox_attention_refreshes_for_read_marks_quiet_runs_task_feeds_and_activities() {
        let projection = InboxProjection::default();
        let tasks = Rc::new(Vec::new());
        let mut quiet = HashSet::new();
        let mut viewed = serde_json::json!({"session": "2026-12-05T00:00:00Z"});
        let visits = Cell::new(0);
        let derive = || {
            visits.set(visits.get() + 1);
            Vec::new()
        };
        projection.get(&tasks, 0, None, &quiet, derive);
        projection.get(&tasks, 0, Some(&viewed), &quiet, derive);
        projection.get(&tasks, 0, Some(&viewed.clone()), &quiet, derive);
        assert_eq!(visits.get(), 2, "equal read marks share the projection");
        viewed["session"] = serde_json::json!("2026-12-05T00:00:01Z");
        projection.get(&tasks, 0, Some(&viewed), &quiet, derive);
        quiet.insert(TaskId::from_uuid(Uuid::from_u128(1)));
        projection.get(&tasks, 0, Some(&viewed), &quiet, derive);
        let next_feed = Rc::new(Vec::new());
        projection.get(&next_feed, 0, Some(&viewed), &quiet, derive);
        projection.get(&next_feed, 0, None, &quiet, derive);
        assert_eq!(visits.get(), 6);
        projection.get(&next_feed, 1, None, &quiet, derive);
        assert_eq!(visits.get(), 7, "a changed activity refreshes the states");
    }
}
impl SessionCards {
    fn clear_covers(&mut self, scope: &str) {
        for ((owner, _), surface) in &mut self.surfaces {
            if owner == scope {
                surface.cover = None;
            }
        }
    }
}
pub(in crate::shell) struct InboxPanelState {
    pub open: bool,
    pub pager: InboxPager,
    pub focus: FocusHandle,
    pub return_focus: Option<FocusHandle>,
    pub draft_project: Option<backend_protocol::ProjectId>,
    pub empty_help: bool,
}
pub(in crate::shell) type CardClose =
    Rc<dyn Fn(&mut ChroShell, &mut Window, &mut Context<ChroShell>)>;
pub(in crate::shell) type CardStep = Rc<dyn Fn(&mut ChroShell, isize, &mut Context<ChroShell>)>;
/// Show what the card's session changed (its run's changes).
pub(in crate::shell) type CardChanges = Rc<
    dyn Fn(&mut ChroShell, TaskId, backend_protocol::RunId, &mut Window, &mut Context<ChroShell>),
>;
pub(in crate::shell) struct SessionCardControls {
    pub pager: Option<InboxPager>,
    pub on_close: CardClose,
    pub on_step: Option<CardStep>,
    pub on_open_changes: CardChanges,
    pub accessory: Option<AnyElement>,
    pub enter: bool,
    pub toggle_shortcut: String,
}

impl ChroShell {
    pub(in crate::shell) fn session_open_button(
        &self,
        id: &'static str,
        on_click: impl Fn(&mut Self, &ClickEvent, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(id)
            .size(px(26.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.0))
            .cursor_pointer()
            .hover(|s| s.bg(p::hover()))
            .tooltip_text(
                cx,
                self.text(T::SessionOpenButton).to_owned(),
                ui_core::MOTION.tooltip_dense_delay,
            )
            .on_click(cx.listener(on_click))
            .child(icon("external-link", 16.0, p::muted()))
            .into_any_element()
    }

    /// Keep one editor per surface and destination: paging never overwrites a draft.
    pub(in crate::shell) fn prepare_session_card(
        &mut self,
        scope: &str,
        target: SessionCardTarget,
        cx: &mut Context<Self>,
    ) -> TabId {
        if scope == "edge"
            && self
                .session_cards
                .active_card
                .and_then(|id| self.card_surface(id))
                .is_none_or(|surface| surface.target != target)
        {
            self.reset_edge_side_panel(cx);
        }
        let key = (scope.to_owned(), target);
        if !self.session_cards.surfaces.contains_key(&key) {
            let (task_id, title) = match target {
                SessionCardTarget::Session(id) => (
                    Some(id),
                    self.sessions
                        .read(cx)
                        .display_task(id)
                        .map(|t| t.title)
                        .unwrap_or_default(),
                ),
                SessionCardTarget::NewSession(id) => (
                    None,
                    self.sessions
                        .read(cx)
                        .backend_projects()
                        .iter()
                        .find(|p| p.id == id)
                        .map(|p| p.name.clone())
                        .unwrap_or_default(),
                ),
            };
            let mut tab = Tab::new(TabKind::Session {
                task_id,
                run_id: None,
            });
            tab.title = title;
            tab.id = card_tab_id(scope, target);
            if self
                .session_cards
                .surfaces
                .values()
                .any(|s| s.tab.id == tab.id)
            {
                tab.id = TabId::new();
            }
            self.session_cards.surfaces.insert(
                key.clone(),
                CardSurface {
                    tab,
                    target,
                    cover: None,
                },
            );
        }
        let tab_id = self.session_cards.surfaces[&key].tab.id;
        self.session_cards.active_card = Some(tab_id);
        self.ensure_composer(tab_id, cx);
        let placeholder = match target {
            SessionCardTarget::Session(id) => self.text_with(
                T::InboxReplyPlaceholder,
                &[(
                    "title",
                    self.sessions
                        .read(cx)
                        .display_task(id)
                        .map(|t| t.title)
                        .unwrap_or_default()
                        .as_str(),
                )],
            ),
            SessionCardTarget::NewSession(_) => self.text_with(
                T::InboxNewSessionPlaceholder,
                &[(
                    "place",
                    self.session_cards.surfaces[&key].tab.title.as_str(),
                )],
            ),
        };
        if let Some(input) = self.composers.get(&tab_id) {
            input.update(cx, |i, cx| {
                i.set_placeholder(placeholder, cx);
                if self.is_edge() {
                    i.set_editor_presentation(false, 14.0, 22.75, cx);
                    i.set_max_height(128.0, cx);
                }
            });
        }

        if let SessionCardTarget::Session(id) = target {
            self.api.select_task(id);
        }
        let run = self
            .selected_run_id_for_tab(tab_id, cx)
            .filter(|_| !self.tab_worktree_cleaned_up(tab_id, cx));
        self.api.set_card_stats_scope(scope, run);
        self.sync_execution_options(cx);
        tab_id
    }
    pub(in crate::shell) fn card_surface(&self, tab_id: TabId) -> Option<&CardSurface> {
        self.session_cards
            .surfaces
            .values()
            .find(|s| s.tab.id == tab_id)
    }
    pub(in crate::shell) fn toggle_card_cover(
        &mut self,
        tab_id: TabId,
        cover: CardCover,
        cx: &mut Context<Self>,
    ) {
        if let Some(surface) = self
            .session_cards
            .surfaces
            .values_mut()
            .find(|s| s.tab.id == tab_id)
        {
            surface.cover = if surface.cover == Some(cover) {
                None
            } else {
                Some(cover)
            };
        }
        cx.notify();
    }
    pub(in crate::shell) fn inbox_sessions(
        &self,
        order: crate::inbox::SessionOrder,
        cx: &App,
    ) -> Rc<Vec<InboxSession>> {
        let (tasks, projection) = match order {
            crate::inbox::SessionOrder::Indicator => (
                self.sidebar_visible_tasks_unordered(cx),
                &self.session_cards.inbox_indicator,
            ),
            crate::inbox::SessionOrder::Pager => (
                self.sidebar_visible_tasks(cx),
                &self.session_cards.inbox_pager,
            ),
        };
        projection.get(
            &tasks,
            self.sessions.read(cx).revision(),
            self.draft_ui_state
                .get(crate::session_read_state::STORAGE_KEY),
            self.automations.store.quiet_session_ids(),
            || {
                let mut sessions = tasks
                    .iter()
                    .filter_map(|task| {
                        let id = task.id.to_string();
                        Some(InboxSession {
                            id: task.id,
                            state: crate::inbox::session_state(
                                task,
                                self.session_activity(task, cx),
                                crate::session_read_state::last_viewed_at(
                                    &self.draft_ui_state,
                                    &id,
                                ),
                                self.automations.store.is_quiet(task.id),
                            )?,
                            updated_at: task.updated_at,
                        })
                    })
                    .collect::<Vec<_>>();
                crate::inbox::order_sessions(
                    &mut sessions,
                    self.sessions
                        .read(cx)
                        .backend_tasks()
                        .iter()
                        .map(|task| (task.id, task.created_at)),
                    order,
                );
                sessions
            },
        )
    }
    pub(in crate::shell) fn inbox_card_tab(&self) -> Option<TabId> {
        if let Some(project) = self.inbox_panel.draft_project {
            return self
                .session_cards
                .surfaces
                .get(&("inbox".into(), SessionCardTarget::NewSession(project)))
                .map(|s| s.tab.id);
        }
        self.inbox_panel
            .pager
            .cursor
            .and_then(|id| {
                self.session_cards
                    .surfaces
                    .get(&("inbox".into(), SessionCardTarget::Session(id)))
            })
            .map(|s| s.tab.id)
    }
    pub(in crate::shell) fn sync_inbox(&mut self, cx: &mut Context<Self>) {
        if !self.inbox_panel.open {
            return;
        }
        if let Some(project) = self.inbox_panel.draft_project {
            self.prepare_session_card("inbox", SessionCardTarget::NewSession(project), cx);
            return;
        }
        let sessions = self.inbox_sessions(crate::inbox::SessionOrder::Pager, cx);
        let existing = self
            .sessions
            .read(cx)
            .backend_tasks()
            .iter()
            .map(|t| t.id)
            .collect();
        self.inbox_panel.pager.sync(
            &sessions,
            &existing,
            crate::session_preferences::inbox_scope(&self.draft_ui_state),
        );
        if let Some(id) = self.inbox_panel.pager.cursor {
            self.prepare_session_card("inbox", SessionCardTarget::Session(id), cx);
            self.mark_card_viewed(id, cx);
        }
    }
    pub(in crate::shell) fn mark_card_viewed(&mut self, id: TaskId, cx: &App) {
        if !self.drafts_hydrated {
            return;
        }
        let Some(task) = self.sessions.read(cx).display_task(id) else {
            return;
        };
        if !matches!(
            self.session_activity(&task, cx),
            SessionActivity::Idle(SessionOutcome::Completed | SessionOutcome::Failed)
        ) {
            return;
        }
        if crate::session_read_state::has_viewed_since(
            crate::session_read_state::last_viewed_at(&self.draft_ui_state, &id.to_string()),
            task.updated_at,
        ) {
            return;
        }
        let now = self
            .utc_now()
            .max(task.updated_at)
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        if let Some(viewed) =
            crate::session_read_state::mark_viewed(&self.draft_ui_state, &id.to_string(), &now)
        {
            let value = serde_json::to_value(viewed).expect("read marks serialize");
            self.draft_ui_state
                .insert(crate::session_read_state::STORAGE_KEY.into(), value.clone());
            self.api
                .set_ui_value(crate::session_read_state::STORAGE_KEY.into(), Some(value));
        }
    }
    pub(in crate::shell) fn toggle_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inbox_panel.open {
            self.close_inbox(window, cx);
            return;
        }
        self.dismiss_sidebar_preview();
        self.inbox_panel.return_focus = window.focused(cx);
        self.inbox_panel.open = true;
        self.session_cards.clear_covers("inbox");
        self.inbox_panel.pager = InboxPager::default();
        self.inbox_panel.draft_project = None;
        self.inbox_panel.empty_help = false;
        self.sync_inbox(cx);
        self.inbox_panel.focus.focus(window, cx);
        cx.notify();
    }
    pub(in crate::shell) fn close_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let owned = self.inbox_panel.focus.contains_focused(window, cx);
        self.inbox_panel.open = false;
        self.session_cards.active_card = None;
        self.api.set_card_stats_scope("inbox", None);
        if owned {
            if let Some(focus) = self.inbox_panel.return_focus.take() {
                focus.focus(window, cx);
            }
        }
        cx.notify();
    }
    pub(in crate::shell) fn step_inbox(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.inbox_panel.draft_project = None;
        self.inbox_panel.pager.step(delta);
        self.sync_inbox(cx);
        if let Some(id) = self.inbox_card_tab() {
            if let Some(s) = self
                .session_cards
                .surfaces
                .values_mut()
                .find(|s| s.tab.id == id)
            {
                s.cover = None;
            }
        }
        cx.notify();
    }
    pub(in crate::shell) fn handle_inbox_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = event.keystroke.key.to_ascii_lowercase();
        let mods = event.keystroke.modifiers;
        if self.settings_state.settings_modal_open
            || self.should_render_command_palette()
            || self.pending_destructive_action.is_some()
            || self.settings_state.onboarding.open
            || self.sidebar_customize.is_some()
            || self.sidebar_project_menu.is_some()
            || self.session_menu.is_some()
            || self.tab_context_menu.is_some()
            || self.file_tree_context_menu.is_some()
            || self.runtime_menu.is_some()
            || self.execution_menu.is_some()
            || self.composer_tools_menu.is_some()
            || self.conflict_menu.is_some()
        {
            return false;
        }
        let composing = self
            .composers
            .values()
            .chain(self.session_ui.approval_other_inputs.values())
            .chain(self.session_ui.title_edit_inputs.values())
            .chain(self.composer_setting_search_inputs.values())
            .chain(std::iter::once(&self.feedback_input))
            .any(|i| i.read(cx).focus_handle().is_focused(window) && i.read(cx).is_composing());
        if crate::inbox::toggle_key(&key, mods.secondary(cx), mods.shift, mods.alt, composing) {
            self.toggle_inbox(window, cx);
            window.prevent_default();
            cx.stop_propagation();
            return true;
        }
        if key == "escape" && self.session_icon_picker.take().is_some() {
            cx.notify();
            window.prevent_default();
            cx.stop_propagation();
            return true;
        }
        if !self.inbox_panel.open {
            return false;
        }
        let in_panel = self.inbox_panel.focus.contains_focused(window, cx);
        let editable =
            self.native_text_input_focused(window, cx) || self.fluid_text_input_focused(window, cx);
        let covered = self
            .inbox_card_tab()
            .and_then(|id| self.card_surface(id))
            .is_some_and(|s| s.cover.is_some())
            || self.inbox_panel.empty_help;
        let at = crate::inbox::KeyContext {
            editable,
            in_panel,
            on_page: window.focused(cx).is_none(),
            covered,
        };
        let action = crate::inbox::key_action(
            &key,
            mods.platform || mods.control || mods.alt,
            composing,
            at,
        );
        use crate::inbox::KeyAction;
        match action {
            Some(KeyAction::Previous) => self.step_inbox(-1, cx),
            Some(KeyAction::Next) => self.step_inbox(1, cx),
            Some(KeyAction::Help) => {
                if let Some(id) = self.inbox_card_tab() {
                    self.toggle_card_cover(id, CardCover::Help, cx);
                } else {
                    self.inbox_panel.empty_help = !self.inbox_panel.empty_help;
                    cx.notify();
                }
            }
            Some(KeyAction::Blur) => self.inbox_panel.focus.focus(window, cx),
            Some(KeyAction::Uncover) => {
                self.inbox_panel.empty_help = false;
                if let Some(id) = self.inbox_card_tab() {
                    if let Some(s) = self
                        .session_cards
                        .surfaces
                        .values_mut()
                        .find(|s| s.tab.id == id)
                    {
                        s.cover = None;
                    }
                }
                cx.notify();
            }
            Some(KeyAction::Close) => self.close_inbox(window, cx),
            None => return false,
        }
        window.prevent_default();
        cx.stop_propagation();
        true
    }
    pub(in crate::shell) fn inbox_question_keys_enabled(&self, window: &Window, cx: &App) -> bool {
        self.inbox_panel.open
            && self.inbox_panel.focus.contains_focused(window, cx)
            && self
                .inbox_card_tab()
                .and_then(|id| self.card_surface(id))
                .is_some_and(|s| s.cover.is_none())
    }
    pub(in crate::shell) fn session_leading_marker(
        &self,
        task: &backend_protocol::Task,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let marker = self.session_marker(task, cx);
        // A session an automation runs in shows a clock in either mode, so
        // the tree tells scheduled sessions apart at a glance; the unread
        // badge sits on the clock's corner.
        let scheduled = self.session_automation(task.id).is_some();
        if marker == TaskStatusMarker::Cleaned
            || !(scheduled || crate::session_icons::enabled(&self.draft_ui_state))
        {
            return self.session_status_marker(task, cx);
        }
        let badge = match marker {
            TaskStatusMarker::CompletedUnread => Some(p::unread_marker()),
            TaskStatusMarker::FailedUnread => Some(p::failed_marker()),
            _ => None,
        };
        let glyph = if scheduled {
            icon("calendar-check", 16.0, p::muted()).into_any_element()
        } else {
            crate::session_icons::render(self.api.task_icon(task.id).as_deref(), 16.0, p::muted())
                .into_any_element()
        };
        icon_badge(glyph, badge, self.transcript_surface()).into_any_element()
    }
    pub(in crate::shell) fn begin_project_session_card(
        &mut self,
        scope: &str,
        project: backend_protocol::ProjectId,
        cx: &mut Context<Self>,
    ) -> TabId {
        let key = (scope.to_owned(), SessionCardTarget::NewSession(project));
        let started = self
            .session_cards
            .surfaces
            .get(&key)
            .is_some_and(|s| !self.is_unsent_session_draft(&s.tab, cx));
        if started {
            if let Some(surface) = self.session_cards.surfaces.remove(&key) {
                self.session_cards.surfaces.insert(
                    (
                        format!("{scope}:started:{}", surface.tab.id),
                        surface.target,
                    ),
                    surface,
                );
            }
        }
        let tab_id = self.prepare_session_card(scope, SessionCardTarget::NewSession(project), cx);
        let shell = cx.weak_entity();
        let window_handle = self.window_handle;
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_, window, app| {
                let _ = shell.update(app, |shell, cx| {
                    if let Some(input) = shell.composers.get(&tab_id) {
                        input.read(cx).focus_handle().focus(window, cx);
                    }
                });
            });
        });
        tab_id
    }
    /// Points a new-session card at another project. The card for that
    /// project takes over this card's draft, so text and attachments survive
    /// the switch, and the surface showing the card follows it.
    pub(in crate::shell) fn retarget_new_session_card(
        &mut self,
        tab_id: TabId,
        project: backend_protocol::ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.execution_menu = None;
        let Some((scope, target)) = self
            .session_cards
            .surfaces
            .iter()
            .find(|(_, surface)| surface.tab.id == tab_id)
            .map(|((scope, _), surface)| (scope.clone(), surface.target))
        else {
            return;
        };
        if target == SessionCardTarget::NewSession(project) {
            if let Some(composer) = self.composers.get(&tab_id) {
                composer.read(cx).focus_handle().focus(window, cx);
            }
            cx.notify();
            return;
        }
        let next = self.begin_project_session_card(&scope, project, cx);
        self.move_composer_draft(tab_id, next, cx);
        match scope.as_str() {
            "edge" => self
                .edge
                .open_panel(crate::edge::model::Panel::NewSession(Some(
                    project.to_string(),
                ))),
            "inbox" => self.inbox_panel.draft_project = Some(project),
            _ => {}
        }
        cx.notify();
    }

    pub(in crate::shell) fn session_icon_button(
        &self,
        id: TaskId,
        source: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let value = self.api.task_icon(id);
        div()
            .id(SharedString::from(format!("session-icon-{source}-{id}")))
            .size(px(28.0))
            .flex_none()
            .rounded(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.bg(p::hover()))
            .tooltip_text(
                cx,
                self.text(T::SessionIconChange),
                ui_core::MOTION.tooltip_dense_delay,
            )
            .on_click(cx.listener(move |shell, _, _, cx| {
                shell.session_icon_picker = if shell.session_icon_picker == Some(id) {
                    None
                } else {
                    Some(id)
                };
                cx.notify();
            }))
            .child(crate::session_icons::render(
                value.as_deref(),
                20.0,
                p::text(),
            ))
            .into_any_element()
    }
    pub(in crate::shell) fn session_icon_picker_popover(
        &self,
        id: TaskId,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id("session-icon-popover")
            .absolute()
            .left(px(340.0_f32.min(
                (f32::from(window.viewport_size().width) - 368.0).max(8.0),
            )))
            .top(px(110.0_f32.min(
                (f32::from(window.viewport_size().height) - 440.0).max(8.0),
            )))
            .w(px(360.0))
            .p(px(14.0))
            .rounded(px(12.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .shadow_lg()
            .occlude()
            .child(self.session_icon_picker_content(id, cx))
            .into_any_element()
    }
    pub(in crate::shell) fn session_icon_picker_content(
        &self,
        id: TaskId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = self.api.task_icon(id);
        let current = crate::session_icons::resolve(current.as_deref());
        let rows = crate::session_icons::NAMES
            .chunks(6)
            .enumerate()
            .map(|(row, names)| {
                div().flex().gap(px(6.0)).children(names.iter().map(|name| {
                    let name = *name;
                    div()
                        .id(SharedString::from(format!("icon-choice-{id}-{row}-{name}")))
                        .flex_1()
                        .h(px(42.0))
                        .rounded(px(9.0))
                        .border_1()
                        .border_color(if current == name {
                            p::text()
                        } else {
                            p::card_border_alpha(0.0)
                        })
                        .bg(p::hover())
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(p::pressed()))
                        .tooltip_text(cx, name, ui_core::MOTION.tooltip_dense_delay)
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            shell.api.request_task_icon(id, name.into());
                            cx.notify();
                        }))
                        .child(crate::session_icons::render(Some(name), 20.0, p::text()))
                }))
            })
            .collect::<Vec<_>>();
        div()
            .id(SharedString::from(format!("session-icon-grid-{id}")))
            .max_h(px(430.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .overflow_y_scroll()
            .children(rows)
            .child(
                div()
                    .mt(px(6.0))
                    .text_size(px(11.5))
                    .text_color(p::muted())
                    .child(
                        self.api
                            .task_icon_error(id)
                            .unwrap_or_else(|| self.text(T::SessionIconDescription).to_owned()),
                    ),
            )
            .into_any_element()
    }
    fn card_help_text(&self, toggle: &str) -> String {
        self.text_with(
            T::InboxHelpDescription,
            &[("toggle", toggle), ("send", &secondary_shortcut("Enter"))],
        )
    }
    /// Adapt session data once for either a regular card or a compact list row.
    pub(in crate::shell) fn session_card_summary(
        &self,
        task: &backend_protocol::Task,
        run_id: Option<backend_protocol::RunId>,
        cx: &App,
    ) -> crate::session_card::SessionSummary {
        let state = crate::inbox::card_state(self.session_activity(task, cx));
        let run = run_id.and_then(|id| self.run_by_id(id, cx));
        crate::session_card::SessionSummary {
            title: task.title.clone(),
            icon_name: self.api.task_icon(task.id),
            executor: task.last_executor.clone(),
            status: Some(state),
            status_label: Some(
                self.text(match state {
                    SessionState::Waiting => T::InboxStatusWaiting,
                    SessionState::Running => T::InboxStatusRunning,
                    SessionState::Completed => T::InboxStatusFinished,
                    SessionState::Failed => T::InboxStatusFailed,
                })
                .to_owned(),
            ),
            project_name: self
                .sessions
                .read(cx)
                .backend_projects()
                .iter()
                .find(|project| project.id == task.project_id)
                .map(|project| project.name.clone()),
            preview: task.note.clone().or_else(|| task.last_summary.clone()),
            branch: task.branch.clone(),
            target_branch: run.and_then(|run| run.target_branch.clone()),
            diff_stats: run
                .map(|run| self.api.card_stats(run.id))
                .unwrap_or_default(),
            automation_line: self.session_automation(task.id).and_then(|automation| {
                crate::automations::list::automation_inbox_line(
                    automation,
                    self.automations.store.run_for_session(task.id),
                    self.utc_now(),
                    &self.automation_context(&automation.timezone),
                )
            }),
        }
    }
    pub(in crate::shell) fn render_session_card(
        &self,
        tab_id: TabId,
        controls: SessionCardControls,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(surface) = self.card_surface(tab_id) else {
            return div().into_any_element();
        };
        let task = self
            .task_id_for_tab(tab_id)
            .and_then(|id| self.sessions.read(cx).display_task(id));
        let mut summary = task
            .as_ref()
            .map(|task| {
                self.session_card_summary(task, self.selected_run_id_for_tab(tab_id, cx), cx)
            })
            .unwrap_or_else(|| crate::session_card::SessionSummary {
                title: surface.tab.title.clone(),
                ..Default::default()
            });
        // The full conversation below owns the preview in an interactive card.
        summary.preview = None;
        let cover = surface.cover;
        let close = controls.on_close;
        let leading = task
            .as_ref()
            .map(|task| {
                let value = self.api.task_icon(task.id);
                div()
                    .id(SharedString::from(format!("card-icon-{tab_id}")))
                    .size(px(if self.is_edge() { 24.0 } else { 28.0 }))
                    .flex_none()
                    .rounded(px(7.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(p::hover()))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.toggle_card_cover(tab_id, CardCover::Picker, cx)
                    }))
                    .child(
                        crate::session_icons::render(
                            value.as_deref(),
                            if self.is_edge() { 16.0 } else { 20.0 },
                            p::text(),
                        )
                        .when(self.is_edge(), |glyph| {
                            glyph.pixel_snap().raster_at_device_scale()
                        }),
                    )
                    .into_any_element()
            })
            .unwrap_or_else(|| div().into_any_element());
        let mut header = div().flex().items_center().gap(px(6.0));
        if let Some(pager) = &controls.pager {
            if let Some(indicator) = pager.indicator() {
                header = header.child(div().text_size(px(12.0)).text_color(p::muted()).child(
                    if indicator.dots {
                        (0..indicator.total)
                            .map(|i| if i == indicator.index { "●" } else { "·" })
                            .collect::<Vec<_>>()
                            .join(" ")
                    } else {
                        format!("{} / {}", indicator.index + 1, indicator.total)
                    },
                ));
                for (delta, name, label, enabled) in [
                    (-1, "chevron-left", "J", pager.index > 0),
                    (1, "chevron-right", "K", pager.index + 1 < pager.order.len()),
                ] {
                    let step = controls.on_step.clone();
                    header = header.child(card_header_button(
                        self.is_edge(),
                        format!("card-page-{tab_id}-{label}"),
                        name,
                        label,
                        enabled,
                        cx.listener(move |s, _, _, cx| {
                            if enabled {
                                if let Some(step) = &step {
                                    step(s, delta, cx);
                                }
                            }
                        }),
                    ));
                }
            }
        }
        header = header.child(card_header_button(
            self.is_edge(),
            format!("card-help-{tab_id}"),
            "circle-help",
            "",
            true,
            cx.listener(move |s, _, _, cx| s.toggle_card_cover(tab_id, CardCover::Help, cx)),
        ));
        // What the session changed; nothing while it changed nothing.
        let changes = task.as_ref().map(|task| task.id).zip(
            self.selected_run_id_for_tab(tab_id, cx)
                .filter(|_| !self.tab_worktree_cleaned_up(tab_id, cx))
                .filter(|run| self.api.card_file_count(*run) > 0),
        );
        if let Some((task_id, run)) = changes {
            let (additions, deletions) = summary.diff_stats;
            let (added, deleted) = crate::session_card::diff_stat_labels(summary.diff_stats);
            let active = self.is_edge() && self.edge_panel_changes_open(run);
            let tooltip = self.text_with(
                T::EdgeSessionChangesTooltip,
                &[
                    (
                        "branch",
                        &crate::session_card::branch_label(
                            summary.branch.as_deref(),
                            summary.target_branch.as_deref(),
                        ),
                    ),
                    ("added", &crate::session_card::diff_count(additions)),
                    ("deleted", &crate::session_card::diff_count(deletions)),
                    ("count", &self.api.card_file_count(run).to_string()),
                ],
            );
            let open_changes = controls.on_open_changes.clone();
            header = header.child(
                div()
                    .id("session-card-changes")
                    .h(px(23.0))
                    .px(px(7.0))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(if active { p::blue() } else { p::card_border() })
                    .when(active, |chip| chip.bg(p::hover()))
                    .cursor_pointer()
                    .hover(|s| s.bg(p::hover()))
                    .tooltip_text(cx, tooltip, ui_core::MOTION.tooltip_dense_delay)
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        open_changes(shell, task_id, run, window, cx)
                    }))
                    .child(icon("git-branch", 12.0, p::muted()))
                    .child(div().text_color(p::added()).child(added))
                    .child(div().text_color(p::deleted()).child(deleted)),
            );
        }
        header = header.child(card_header_button(
            self.is_edge(),
            format!("card-close-{tab_id}"),
            "x",
            "esc",
            true,
            cx.listener(move |s, _, w, cx| close(s, w, cx)),
        ));
        let head = div()
            .flex_none()
            .px(px(14.0))
            .pt(px(8.0))
            .pb(px(if self.is_edge() { 0.0 } else { 5.0 }))
            .child(crate::session_card::render(
                &summary,
                if self.window_id == "edge" {
                    crate::session_card::SessionCardVariant::Compact
                } else {
                    crate::session_card::SessionCardVariant::Regular
                },
                crate::session_card::SessionCardSlots {
                    leading: Some(leading),
                    trailing: Some(header.into_any_element()),
                },
            ));
        let body = if cover == Some(CardCover::Picker) {
            task.as_ref()
                .map(|t| self.session_icon_picker_content(t.id, cx))
                .unwrap_or_else(|| div().into_any_element())
        } else if cover == Some(CardCover::Help) {
            div()
                .p(px(14.0))
                .text_size(px(13.0))
                .line_height(px(27.0))
                .child(self.card_help_text(&controls.toggle_shortcut))
                .into_any_element()
        } else {
            let entries = self.projected_conversation_entries(tab_id, cx);
            let stream = task
                .as_ref()
                .and_then(|t| self.conversation_model.read(cx).stream(t.id));
            let content = if entries.is_empty() {
                match stream {
                    Some(ConversationStreamState::Loading) => div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(crate::icons::spinner(20.0, p::muted()))
                        .into_any_element(),
                    Some(ConversationStreamState::Error(error)) => div()
                        .text_size(px(12.0))
                        .text_color(p::deleted())
                        .child(error.clone())
                        .into_any_element(),
                    Some(ConversationStreamState::HistoryLoadFailed) => div()
                        .text_size(px(12.0))
                        .text_color(p::deleted())
                        .child(self.text(T::ConversationHistoryLoadFailed))
                        .into_any_element(),
                    _ => div().into_any_element(),
                }
            } else {
                self.rich_conversation(tab_id, &entries, cx)
            };
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(content)
                .into_any_element()
        };
        let mut card = div()
            .size_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(head)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .px(px(if self.is_edge() { 0.0 } else { 12.0 }))
                    .pt(px(if self.is_edge() { 6.0 } else { 7.0 }))
                    .pb(px(if self.is_edge() { 0.0 } else { 7.0 }))
                    .child(body),
            );
        if cover.is_none() {
            card = card.child(self.composer_area(tab_id, controls.accessory, None, cx));
        }
        if controls.enter {
            card.with_animation(
                SharedString::from(format!("card-enter-{tab_id}")),
                Animation::new(Duration::from_millis(120)),
                |d, t| d.opacity(t),
            )
            .into_any_element()
        } else {
            card.into_any_element()
        }
    }
    pub(in crate::shell) fn inbox_button(
        &self,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = crate::inbox::unread_count(
            &self.inbox_sessions(crate::inbox::SessionOrder::Indicator, cx),
            self.inbox_panel.open.then_some(&self.inbox_panel.pager),
            crate::session_preferences::inbox_scope(&self.draft_ui_state),
        );
        // The edge's coloured ring belongs to edge tiles. The main window
        // marks unread the way its left panel does: a corner badge, with the
        // count in the tooltip and the inbox row.
        let unread = count.is_some();
        if compact {
            use super::render::titlebar;
            let label = count.map_or_else(
                || self.text(T::InboxTitle).to_owned(),
                |n| self.text_with(T::InboxCount, &[("count", &n.to_string())]),
            );
            let ink = if self.inbox_panel.open {
                titlebar::foreground()
            } else {
                titlebar::muted()
            };
            return div()
                .id("titlebar-inbox")
                .group("titlebar-inbox")
                .flex_none()
                .size(px(titlebar::BUTTON))
                .mx(px(titlebar::INBOX_MARGIN))
                .rounded(px(titlebar::RADIUS))
                .flex()
                .items_center()
                .justify_center()
                .text_color(ink)
                .hover(|style| style.text_color(titlebar::foreground()))
                .cursor_pointer()
                .on_click(cx.listener(|s, _, w, cx| s.toggle_inbox(w, cx)))
                .tooltip_text(cx, label, 700)
                .child(icon_badge(
                    icon("titlebar-inbox", 16.0, ink).group_hover("titlebar-inbox", |style| {
                        style.text_color(titlebar::foreground())
                    }),
                    unread.then(p::unread_marker),
                    titlebar::background(),
                ))
                .into_any_element();
        }
        let trailing = match count {
            Some(n) => sidebar_nav_count(n),
            None => div()
                .flex_none()
                .text_size(px(11.0))
                .text_color(p::muted())
                .child(secondary_shortcut("J"))
                .into_any_element(),
        };
        // The left panel marks unread sessions with a corner badge and a
        // semibold title; the inbox row says it holds them the same way.
        // Waiting for an answer gets no colour of its own here: amber already
        // means failed in this panel.
        sidebar_nav_row(
            "sidebar-inbox",
            false,
            unread,
            icon_badge(
                icon("inbox-tray", 16.0, p::muted()),
                unread.then(p::unread_marker),
                self.transcript_surface(),
            ),
            self.text(T::InboxTitle),
            Some(trailing),
        )
        .on_click(cx.listener(|s, _, w, cx| s.toggle_inbox(w, cx)))
        .tooltip_text(
            cx,
            format!("{}  {}", self.text(T::InboxTitle), secondary_shortcut("J")),
            ui_core::MOTION.tooltip_dense_delay,
        )
        .into_any_element()
    }
    pub(in crate::shell) fn render_inbox_panel(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let beside = !self.workspace.chrome.left_dock.collapsed;
        let left = if beside {
            PANE_GAP + self.workspace.chrome.left_dock.width + 14.0
        } else {
            8.0
        };
        let top = TOP_BAR_HEIGHT + if beside { 86.0 } else { 8.0 };
        let width = 480.0_f32.min((f32::from(window.viewport_size().width) - left - 8.0).max(0.0));
        let height =
            640.0_f32.min((f32::from(window.viewport_size().height) - top - 12.0).max(0.0));
        let content = if let Some(tab_id) = self.inbox_card_tab() {
            let id = self.task_id_for_tab(tab_id);
            let project = self.card_surface(tab_id).and_then(|s| match s.target {
                SessionCardTarget::NewSession(id) => Some(id),
                SessionCardTarget::Session(id) => self
                    .sessions
                    .read(cx)
                    .display_task(id)
                    .map(|t| t.project_id),
            });
            let accessory = div()
                .flex()
                .items_center()
                .gap(px(3.0))
                .when_some(project, |d, project| {
                    d.child(card_button(
                        "inbox-new-session".into(),
                        "plus",
                        "",
                        true,
                        cx.listener(move |s, _, _, cx| {
                            s.inbox_panel.draft_project = Some(project);
                            s.begin_project_session_card("inbox", project, cx);
                            cx.notify();
                        }),
                    ))
                })
                .child(self.session_open_button(
                    "inbox-open-session",
                    move |s, _, w, cx| {
                        s.close_inbox(w, cx);
                        if let Some(id) = id {
                            if let Some(t) = s.sessions.read(cx).display_task(id) {
                                s.open_session(id, t.title, cx);
                            }
                        }
                    },
                    cx,
                ))
                .into_any_element();
            self.render_session_card(
                tab_id,
                SessionCardControls {
                    pager: self
                        .inbox_panel
                        .draft_project
                        .is_none()
                        .then(|| self.inbox_panel.pager.clone()),
                    on_close: Rc::new(|s, w, cx| s.close_inbox(w, cx)),
                    on_step: Some(Rc::new(|s, d, cx| s.step_inbox(d, cx))),
                    // The main window has no panel beside the card: the
                    // session opens on its Git panel.
                    on_open_changes: Rc::new(|s, task_id, _, w, cx| {
                        s.close_inbox(w, cx);
                        if let Some(task) = s.sessions.read(cx).display_task(task_id) {
                            s.open_session(task_id, task.title, cx);
                        }
                        s.capture_panel_open = false;
                        s.workspace.chrome.right_dock.active_panel =
                            Some(RightDockPanel::SourceControl);
                        s.workspace.chrome.right_dock.collapsed = false;
                        s.persist_workspace_ui();
                        cx.notify();
                    }),
                    accessory: id.map(|_| accessory),
                    enter: self.inbox_panel.pager.shown.len() > 1,
                    toggle_shortcut: secondary_shortcut("J"),
                },
                cx,
            )
        } else {
            div()
                .size_full()
                .p(px(14.0))
                .flex()
                .flex_col()
                .gap(px(20.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .child(div().flex_1().child(self.text(T::InboxTitle)))
                        .child(card_button(
                            "inbox-empty-close".into(),
                            "x",
                            "esc",
                            true,
                            cx.listener(|s, _, w, cx| s.close_inbox(w, cx)),
                        )),
                )
                .child(
                    div()
                        .text_center()
                        .text_size(px(13.0))
                        .text_color(p::muted())
                        .child(if self.inbox_panel.empty_help {
                            self.card_help_text(&secondary_shortcut("J"))
                        } else {
                            self.text(T::InboxAllCaughtUp).to_owned()
                        }),
                )
                .into_any_element()
        };
        div()
            .id("inbox-panel")
            .track_focus(&self.inbox_panel.focus)
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(width))
            .h(px(
                if self.inbox_card_tab().is_none() && !self.inbox_panel.empty_help {
                    200.0_f32.min(height)
                } else {
                    height
                },
            ))
            .rounded(px(16.0))
            .overflow_hidden()
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .shadow_lg()
            .occlude()
            .child(content)
            .popup_motion(PopupSide::Right)
    }
}
fn card_header_button(
    edge: bool,
    id: String,
    name: &str,
    label: &str,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    if !edge {
        return card_button(id, name, label, enabled, on_click);
    }
    let help = name == "circle-help";
    let ink = if enabled { p::text() } else { p::muted() };
    div()
        .pixel_snap_border()
        .id(SharedString::from(id))
        .h(px(24.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(4.0))
        .rounded(px(12.0))
        .bg(if help {
            crate::edge::style::selected()
        } else if enabled {
            crate::edge::style::raised()
        } else {
            crate::edge::style::with_alpha(crate::edge::style::raised(), 0.5)
        })
        .text_color(ink)
        .when(help, |d| d.w(px(24.0)))
        .when(!help, |d| {
            d.pl(px(if name == "x" { 8.0 } else { 7.0 })).pr(px(2.0))
        })
        .when(!help && name != "x", |d| d.w(px(49.0)))
        .when(enabled, |d| d.cursor_pointer())
        .on_click(move |e, w, cx| {
            if enabled && e.standard_click() {
                on_click(e, w, cx);
            }
        })
        .child(
            (if help {
                gpui::svg()
                    .path("icons/session-card/question.svg")
                    .size(px(15.0))
                    .text_color(ink)
            } else {
                crate::icons::icon_with_stroke(name, 15.0, ink, 1.8)
            })
            .pixel_snap()
            .raster_at_device_scale()
            .left_0()
            .top_0(),
        )
        .when(!label.is_empty(), |d| {
            d.child(
                div()
                    .pixel_snap_border()
                    .min_w(px(20.0))
                    .h(px(20.0))
                    .px(px(if name == "x" { 7.0 } else { 5.0 }))
                    .rounded(px(6.0))
                    .bg(if enabled {
                        crate::edge::style::selected()
                    } else {
                        crate::edge::style::raised()
                    })
                    .text_color(crate::edge::style::secondary_ink())
                    .text_size(px(12.0))
                    .line_height(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(label.to_owned()),
            )
        })
}

fn card_button(
    id: String,
    name: &str,
    label: &str,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    div()
        .id(SharedString::from(id))
        .h(px(28.0))
        .min_w(px(28.0))
        .px(px(4.0))
        .flex_none()
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(3.0))
        .text_size(px(10.0))
        .text_color(p::muted())
        .when(!enabled, |d| d.opacity(0.4))
        .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(p::hover())))
        .on_click(move |e, w, cx| {
            if enabled && e.standard_click() {
                on_click(e, w, cx);
            }
        })
        .child(icon(name, 14.0, p::muted()))
        .child(label.to_owned())
}

/// Stable surface-scoped editor identity, distinct from a session pane's id.
fn card_tab_id(scope: &str, target: SessionCardTarget) -> TabId {
    let (id, kind) = match target {
        SessionCardTarget::Session(id) => (id.into_uuid(), 1_u128),
        SessionCardTarget::NewSession(id) => (id.into_uuid(), 2_u128),
    };
    let hash = scope.bytes().fold(0xcbf29ce484222325_u64, |hash, b| {
        (hash ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    TabId(Uuid::from_u128(
        id.as_u128() ^ ((u128::from(hash) << 64) | kind),
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reopening_clears_only_the_inbox_cover_without_replacing_its_draft_identity() {
        let target = SessionCardTarget::Session(TaskId::from_uuid(Uuid::from_u128(42)));
        let mut cards = SessionCards::default();
        for scope in ["inbox", "edge"] {
            let mut tab = Tab::new(TabKind::Session {
                task_id: None,
                run_id: None,
            });
            tab.id = card_tab_id(scope, target);
            cards.surfaces.insert(
                (scope.to_owned(), target),
                CardSurface {
                    tab,
                    target,
                    cover: Some(CardCover::Help),
                },
            );
        }
        let original = cards.surfaces[&("inbox".to_owned(), target)].tab.id;
        cards.clear_covers("inbox");
        assert_eq!(cards.surfaces[&("inbox".to_owned(), target)].cover, None);
        assert_eq!(
            cards.surfaces[&("edge".to_owned(), target)].cover,
            Some(CardCover::Help)
        );
        assert_eq!(
            cards.surfaces[&("inbox".to_owned(), target)].tab.id,
            original
        );
    }
    #[test]
    fn card_editors_are_stable_and_surface_and_target_scoped() {
        let id = TaskId::from_uuid(Uuid::from_u128(42));
        let target = SessionCardTarget::Session(id);
        assert_eq!(card_tab_id("inbox", target), card_tab_id("inbox", target));
        assert_ne!(card_tab_id("inbox", target), card_tab_id("edge", target));
        assert_ne!(
            card_tab_id("inbox", target),
            card_tab_id(
                "inbox",
                SessionCardTarget::NewSession(backend_protocol::ProjectId::from_uuid(
                    id.into_uuid()
                ))
            )
        );
    }
}

#[cfg(test)]
mod retarget_tests {
    use std::rc::Rc;

    use super::super::test_host::{open_fixture_project, open_window};
    use super::*;

    fn second_project(
        shell: &Entity<ChroShell>,
        cx: &mut gpui::VisualTestContext,
    ) -> backend_protocol::ProjectId {
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let mut project = shell.sessions.read(cx).backend_projects()[0].clone();
                project.id = backend_protocol::ProjectId::from_uuid(Uuid::from_u128(0x5eed));
                project.name = "Second".into();
                project.git_repo_path = "/second".into();
                shell.sessions.update(cx, |sessions, cx| {
                    sessions.upsert_project(project.clone(), cx)
                });
                project.id
            })
        })
    }

    /// Choosing another project in a new-session card's tray moves the
    /// draft to that project's card and the surface follows it.
    #[gpui::test]
    fn choosing_a_project_moves_the_draft_to_that_projects_card(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        let first = open_fixture_project(&shell, cx);
        let second = second_project(&shell, cx);

        let from = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.inbox_panel.draft_project = Some(first);
                let tab = shell.begin_project_session_card("inbox", first, cx);
                shell.composers[&tab].update(cx, |input, cx| input.set_content("ship it", cx));
                shell.persist_composer_text(tab, "ship it");
                assert!(shell.composer_picks_project(tab));
                tab
            })
        });
        cx.run_until_parked();

        let to = cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.retarget_new_session_card(from, second, window, cx);
                shell.session_cards.active_card.expect("a card stays open")
            })
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert_ne!(to, from);
            assert_eq!(
                shell.card_surface(to).map(|surface| surface.target),
                Some(SessionCardTarget::NewSession(second))
            );
            assert_eq!(shell.inbox_panel.draft_project, Some(second));
            assert_eq!(shell.composers[&to].read(cx).content(), "ship it");
            assert_eq!(shell.composers[&from].read(cx).content(), "");
            assert!(shell.stored_draft(from).is_none());
            assert_eq!(
                shell
                    .execution_options
                    .get(&to)
                    .and_then(|state| state.project_id),
                Some(second)
            );
        });
    }

    /// A card whose prompt was sent is a session in creation: a new session
    /// started before the backend names its task opens on an empty card.
    #[gpui::test]
    fn a_new_card_does_not_reuse_one_whose_prompt_awaits_its_task(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        let project = open_fixture_project(&shell, cx);
        let sent = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.begin_project_session_card("inbox", project, cx)
            })
        });
        cx.run_until_parked();
        let submitted = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.submit_tab_composer(sent, "Fix the build".into(), cx)
            })
        });
        assert!(submitted, "the prompt was sent");

        let fresh = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.begin_project_session_card("inbox", project, cx)
            })
        });
        cx.run_until_parked();

        assert_ne!(fresh, sent);
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(
                !shell.tab_is_sending(fresh, cx),
                "the new card accepts a prompt"
            );
            assert!(
                shell
                    .sessions
                    .read(cx)
                    .local()
                    .pending_prompts
                    .contains_key(&sent),
                "the sent prompt keeps its card"
            );
            assert!(shell.card_surface(sent).is_some(), "the sent card stays");
        });
    }

    /// A pane's composer has its project heading; only cards offer the choice.
    #[gpui::test]
    fn only_new_session_cards_offer_the_project_choice(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            let pane_tab = shell.workspace.layout.tabs()[0].id;
            assert!(!shell.composer_picks_project(pane_tab));
        });
    }

    /// On the edge the panel follows the card to the chosen project.
    #[gpui::test]
    fn the_edge_shows_the_card_of_the_chosen_project(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        let first = open_fixture_project(&shell, cx);
        let second = second_project(&shell, cx);
        let from = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.begin_project_session_card("edge", first, cx)
            })
        });
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.retarget_new_session_card(from, second, window, cx)
            })
        });
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert_eq!(
                shell.edge.panel,
                crate::edge::model::Panel::NewSession(Some(second.to_string()))
            );
            assert!(shell.execution_menu.is_none());
        });
    }
}
