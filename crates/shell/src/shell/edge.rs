//! Compact edge chrome around the regular session surface. In particular,
//! answers, approvals, message queueing and image uploads have one owner.

use super::*;
use crate::edge::{
    self,
    model::{self, Dot, HitRegion, Panel, Rect, Side, Status, Target},
    option_tap::OptionGesture,
};
use crate::relation_connector::{DelegationTree, TreeRow};
use gpui::{point, FontWeight, PaintOrderedParent};

/// How often the edge steps while a timer or transition is pending.
const EDGE_STEP_INTERVAL: Duration = Duration::from_millis(8);

/// The edge window's event sources and the task that steps it. Dropped
/// with the shell, which stops them.
pub(super) struct EdgeDriver {
    wake: futures::channel::mpsc::UnboundedSender<()>,
    _pump: Task<()>,
    _input: Option<Task<()>>,
    _read_state: Task<()>,
    _displays: gpui::Subscription,
}

pub(super) fn session_panel_height(window_height: f32) -> f32 {
    (window_height - 48.0).clamp(100.0, 640.0)
}

pub(super) fn session_panel_height_for(window_height: f32, expanded_for_approval: bool) -> f32 {
    if expanded_for_approval {
        (window_height - 48.0).clamp(100.0, 760.0)
    } else {
        session_panel_height(window_height)
    }
}

impl ChroShell {
    pub(crate) fn edge_capture_help(&self) -> &'static str {
        self.text(T::EdgeCaptureHelp)
    }
    /// Opens the main window's view `view`; `false` for a view it does not
    /// have.
    pub(crate) fn edge_main_view(&mut self, view: &str, cx: &mut Context<Self>) -> bool {
        match view {
            "settings" => self.open_settings(cx),
            "feedback" => {
                self.feedback_popover_open = true;
                cx.notify();
            }
            _ => return false,
        }
        true
    }
    pub fn is_edge(&self) -> bool {
        self.window_id == edge::WINDOW_ID
    }

    /// The surface a transcript is painted on: the edge panel in the edge
    /// window, the content card everywhere else.
    pub fn transcript_surface(&self) -> gpui::Rgba {
        if self.is_edge() {
            edge::style::surface()
        } else {
            p::card_bg()
        }
    }

    /// The region picker could not go on: the edge says why.
    pub fn edge_capture_failed(&mut self, reason: String, cx: &mut Context<Self>) {
        self.edge.set_talk(model::Talk::Notice(reason));
        cx.notify();
    }

    /// The region picker closed: the edge collapses after its usual delay.
    pub fn edge_capture_closed(&mut self, cx: &mut Context<Self>) {
        self.edge.capture_open = false;
        let now = self.edge.now();
        self.edge.delays.schedule_collapse(now);
        cx.notify();
    }

    /// The host's edge platform. Edge behavior runs only in the edge
    /// window, which only a host with an edge platform opens.
    pub(crate) fn edge_platform(&self) -> std::rc::Rc<dyn super::EdgePlatform> {
        self.edge_platform
            .clone()
            .expect("the edge window is opened with an edge platform")
    }

    pub fn close_edge_panel(&mut self, cx: &mut Context<Self>) {
        self.reset_edge_side_panel(cx);
        self.edge.dismiss_panel();
        self.edge.help = false;
        self.session_ui.title_editing = None;
        self.conversation_views.deactivate_find_except(None);
        self.session_icon_picker = None;
        self.runtime_menu = None;
        self.execution_menu = None;
        self.composer_tools_menu = None;
        self.conflict_menu = None;
        self.references_popover = None;
        self.close_conversation_context_menu(cx);
        if let Some(tab) = self.session_cards.active_card {
            self.composer_popovers.remove(&tab);
        }
        self.session_cards.active_card = None;
        self.api.set_card_stats_scope("edge", None);
        cx.notify();
    }

    pub(super) fn edge_enabled(&self) -> bool {
        let offered = self
            .settings_state
            .feature_flags_panel
            .load
            .registry()
            .iter()
            .find(|flag| flag.key == "edge_toolbar")
            .map(|flag| flag.enabled)
            .unwrap_or(true);
        self.host
            .capabilities()
            .contains(&ui_core::host::Capability::EdgeWindow)
            && self.feature_flag_enabled("edge_toolbar", offered)
    }

    pub(super) fn sync_edge(&self, cx: &mut Context<Self>) {
        if self.is_edge() {
            return;
        }
        let enabled = self.edge_enabled();
        // The host creates the edge shell after this update, on the next
        // foreground turn.
        self.lifecycle(ui_core::host::Lifecycle::SetEdgeWindow { enabled }, cx);
    }

    pub(super) fn toggle_edge_enabled(&mut self, cx: &mut Context<Self>) {
        let enabled = !self.edge_enabled();
        self.beta.set("edge_toolbar", enabled);
        let enabled = self.edge_enabled();
        self.lifecycle(ui_core::host::Lifecycle::SetEdgeWindow { enabled }, cx);
        cx.notify();
    }

    /// The session row under the pointer in the edge list, or the one it
    /// previews.
    pub(super) fn edge_hovered_task(&self) -> Option<TaskId> {
        self.edge
            .preview
            .as_deref()
            .or_else(|| self.edge.pointer.as_deref()?.strip_prefix("row:"))?
            .parse()
            .ok()
    }

    /// The backend task an edge id names. Edge ids are the task id's string
    /// form; the id is parsed once and looked up in the feed's index, so a
    /// list resolving each of its rows never scans or formats the feed.
    pub(super) fn edge_backend_task<'a>(
        &self,
        id: &str,
        cx: &'a App,
    ) -> Option<&'a backend_protocol::Task> {
        let task_id = id.parse::<TaskId>().ok()?;
        self.sessions.read(cx).backend_task(task_id)
    }

    /// Starts the edge's event sources: the platform's global input, the
    /// read watermarks other windows publish, and display changes. The edge
    /// steps when one of them, a render or a presence change wakes it, and
    /// keeps stepping only while a timer or transition is pending.
    pub fn start_edge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (wake, mut wakes) = futures::channel::mpsc::unbounded::<()>();
        let handle = window.window_handle();
        let pump = cx.spawn(async move |shell, cx| {
            while wakes.next().await.is_some() {
                loop {
                    while wakes.try_recv().is_ok() {}
                    let _profile = crate::metrics::idle::scope("edge.step");
                    let pending = cx.update_window(handle, |_, window, cx| {
                        shell.update(cx, |shell, cx| shell.edge_step(window, cx))
                    });
                    match pending {
                        Ok(Ok(true)) => {}
                        Ok(Ok(false)) => break,
                        Ok(Err(_)) | Err(_) => return,
                    }
                    cx.background_executor().timer(EDGE_STEP_INTERVAL).await;
                }
            }
        });
        let input = self.edge_platform().input().map(|mut samples| {
            cx.spawn(async move |shell, cx| {
                while let Some(sample) = samples.next().await {
                    let delivered = shell.update(cx, |shell, _| {
                        shell.edge.input = Some(sample);
                        shell.wake_edge();
                    });
                    if delivered.is_err() {
                        return;
                    }
                }
            })
        });
        let mut published = crate::session_read_state::watch();
        let read_state = cx.spawn(async move |shell, cx| {
            while published.next().await.is_some() {
                if shell
                    .update(cx, |shell, cx| shell.edge_apply_data(cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        // Screens come and go or change size: the edge docks again.
        let shell = cx.weak_entity();
        let displays = cx.observe_displays(move |_, cx| {
            let _ = cx.update_window(handle, |_, window, cx| {
                shell.update(cx, |shell, cx| {
                    shell.dock_edge_panel_frame(window, true, cx)
                })
            });
        });
        self.edge_driver = Some(EdgeDriver {
            wake,
            _pump: pump,
            _input: input,
            _read_state: read_state,
            _displays: displays,
        });
        self.wake_edge();
    }

    /// Asks for an edge step; wakes coalesce into one.
    pub fn wake_edge(&self) {
        if let Some(driver) = &self.edge_driver {
            let _ = driver.wake.unbounded_send(());
        }
    }

    pub(super) fn edge_dots(&self, cx: &App) -> Vec<Dot> {
        self.sessions
            .read(cx)
            .backend_tasks()
            .iter()
            .filter(|task| !matches!(task.status, TaskStatus::Cancelled))
            .map(|task| {
                let viewed = crate::session_read_state::last_viewed_at(
                    &self.draft_ui_state,
                    &task.id.to_string(),
                );
                let activity = self.session_activity(task, cx);
                // The inbox's attention state: a question or a failure asks
                // for the user, an unread result is done.
                let status = match crate::inbox::session_state(
                    task,
                    activity,
                    viewed,
                    self.automations.store.is_quiet(task.id),
                ) {
                    Some(
                        crate::session_card::SessionCardStatus::Waiting
                        | crate::session_card::SessionCardStatus::Failed,
                    ) => Status::Waiting,
                    Some(crate::session_card::SessionCardStatus::Running) => Status::Running,
                    Some(crate::session_card::SessionCardStatus::Completed) => Status::Done,
                    None => Status::Idle,
                };
                Dot {
                    id: task.id.to_string(),
                    status,
                    awaiting_input: activity.needs_input(),
                    updated: task.updated_at.timestamp_millis(),
                    viewed: viewed
                        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                        .map(|at| at.timestamp_millis()),
                }
            })
            .collect()
    }

    /// Apply the explicit test model atomically before either a poll-driven
    /// or feed-driven frame can start property transitions.
    #[cfg(feature = "edge-parity")]
    pub(super) fn edge_apply_probe_config(
        &mut self,
        config: &edge::probe::Config,
        cx: &mut Context<Self>,
    ) {
        let mut tasks = self.sessions.read(cx).backend_tasks().to_vec();
        let ids = edge::probe::prepare_tasks(&mut tasks, config);
        edge::probe::apply(&mut self.edge, config, &ids);
        if config.surface.starts_with("new-session") {
            self.edge_probe_new_session(config, cx);
        }
        if config.fixtures {
            self.draft_ui_state
                .remove(crate::session_read_state::STORAGE_KEY);
            let fixture = edge::probe::fixture();
            let listed = tasks.clone();
            tasks.retain(|task| ids.contains(&task.id.to_string()));
            let mut projects = self.sessions.read(cx).backend_projects().to_vec();
            for project in projects
                .iter_mut()
                .filter(|p| !p.is_general && tasks.iter().any(|task| task.project_id == p.id))
            {
                project.name = fixture.project_name.clone();
                for tab in self
                    .session_ui
                    .open_project_tabs
                    .iter_mut()
                    .filter(|t| t.id == project.id.to_string())
                {
                    tab.name = fixture.project_name.clone();
                }
            }
            let mut task_previews = tasks
                .iter()
                .map(|task| {
                    (
                        task.id,
                        Some(crate::services::TaskPreview {
                            updated_at: task.updated_at.to_rfc3339(),
                            awaiting_input: task.awaiting_input,
                            state: TaskPreviewState::Ready(crate::services::TaskPreviewContent {
                                exchange: fixture.exchange.clone(),
                                turns: vec![],
                                pending_question: fixture.pending_question.clone(),
                            }),
                        }),
                    )
                })
                .collect::<HashMap<_, _>>();
            let mut entries = tasks.iter().map(|task| {
                let entries=backend_protocol::display_entries_from_log_document(
                    backend_protocol::RunId::from_uuid(Uuid::from_u128(0x20)),
                    &[
                        serde_json::json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"user_message"},"content":fixture.exchange.user}}),
                        serde_json::json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"assistant_message"},"content":fixture.exchange.assistant}}),
                    ]);
                (task.id,std::sync::Arc::new(entries))
            }).collect::<HashMap<_,_>>();
            if !config.surface.starts_with("grow-") {
                let appended = TaskId::from_uuid(
                    "00000000-0000-4000-8000-000000000005"
                        .parse()
                        .expect("synthetic growth task id"),
                );
                // apply_feed merges dirty task snapshots. Explicitly empty
                // the removed synthetic task rather than retaining its feed.
                entries.insert(appended, Default::default());
                task_previews.insert(appended, None);
            }
            let streams = tasks
                .iter()
                .map(|task| (task.id, Some(ConversationStreamState::Ready)))
                .collect();
            self.conversation_model
                .update(cx, |model, _| model.apply_feed(entries, streams));
            self.sessions.update(cx, |sessions, cx| {
                sessions.apply_feed(
                    crate::services::SessionFeedDelta {
                        projects: Some(projects),
                        tasks: Some(listed),
                        task_previews,
                        ..Default::default()
                    },
                    cx,
                )
            });
        }
    }

    /// The probe's new-session card for the first non-chat project;
    /// `new-session-projects` also holds its project picker open.
    #[cfg(feature = "edge-parity")]
    fn edge_probe_new_session(&mut self, config: &edge::probe::Config, cx: &mut Context<Self>) {
        let Some(project) = self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .find(|project| !project.is_general)
            .map(|project| project.id)
        else {
            return;
        };
        self.edge.panel = Panel::NewSession(Some(project.to_string()));
        let tab_id = self.prepare_session_card(
            "edge",
            super::session_cards::SessionCardTarget::NewSession(project),
            cx,
        );
        let picker_open = config.surface == "new-session-projects";
        let already_open = self
            .execution_menu
            .is_some_and(|menu| menu.tab_id == tab_id && menu.view == ExecutionMenuView::Project);
        if picker_open && !already_open {
            // The same search field a press on the chip builds.
            let search =
                Self::build_branch_search(tab_id, cx.weak_entity(), self.text(T::Projects), cx);
            self.branch_search_inputs.insert(tab_id, search);
        }
        self.execution_menu = picker_open.then_some(ExecutionMenuState {
            tab_id,
            view: ExecutionMenuView::Project,
            active_index: 0,
        });
    }

    fn edge_composing(&self, window: &Window, cx: &App) -> bool {
        self.composers
            .values()
            .chain(self.session_ui.approval_other_inputs.values())
            .chain(self.session_ui.title_edit_inputs.values())
            .chain(self.composer_setting_search_inputs.values())
            .any(|input| {
                input.read(cx).focus_handle().is_focused(window) && input.read(cx).is_composing()
            })
            || self.conversation_views.composing_find_input(window, cx)
    }

    fn sample_edge_escape(
        &mut self,
        sample: model::Sample,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let eligible = !window.is_window_active()
            && self.edge.can_show()
            && (self.edge.talk.active()
                || self.edge.customize.is_some()
                || self.edge.more_open
                || self.edge.help
                || self.edge.panel != Panel::Closed
                || self.edge.expanded);
        if self.edge.escape.sample(sample.escape, eligible) && !self.edge_composing(window, cx) {
            let event = KeyDownEvent {
                keystroke: gpui::Keystroke::parse("escape").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            self.handle_edge_escape(&event, window, cx);
        }
    }

    fn handle_edge_escape(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let card = self.session_cards.active_card;
        if self.dictation.flow.phase != crate::dictation_flow::Phase::Idle {
            self.cancel_dictation(cx);
        } else if self.edge.talk.active() {
            self.edge_voice_cancel(cx);
            self.edge.talk = model::Talk::Idle;
            self.edge.delays.schedule_collapse(self.edge.now());
        } else if let Some(menu) = self.edge.customize.take() {
            self.edge.customize = menu.submenu.map(|_| model::Customize::default());
        } else if self.edge.more_open {
            self.edge.more_open = false;
        } else if self.dismiss_conversation_modal(window, cx)
            || self.close_conversation_context_menu(cx)
        {
            return;
        } else if self.session_icon_picker.take().is_some()
            || self.runtime_menu.take().is_some()
            || self.execution_menu.take().is_some()
            || self.composer_tools_menu.take().is_some()
            || self.conflict_menu.take().is_some()
            || self.references_popover.take().is_some()
        {
            if !self
                .composers
                .values()
                .any(|input| input.read(cx).focus_handle().is_focused(window))
            {
                self.focus.focus(window, cx);
            }
        } else if card
            .is_some_and(|tab| self.handle_composer_popover_key(tab, "escape", None, window, cx))
        {
            return;
        } else if let Some(tab) = card.filter(|tab| self.conversation_views.find_open(*tab)) {
            self.close_conversation_find(tab, window, cx);
        } else if let Some(task) = self.session_ui.title_editing {
            self.cancel_title_edit(task, window, cx);
        } else if self.close_edge_side_panel(cx)
            || self.native_text_input_focused(window, cx)
            || self.fluid_text_input_focused(window, cx)
        {
            self.focus.focus(window, cx);
        } else if let Some(surface) = self
            .session_cards
            .surfaces
            .values_mut()
            .find(|surface| Some(surface.tab.id) == card && surface.cover.is_some())
        {
            surface.cover = None;
        } else if self.edge.help {
            self.edge.help = false;
        } else if card.is_some()
            && (self.handle_question_approval_key(event, window, cx)
                || self.handle_active_approval_key(event, window, cx))
        {
            return;
        } else if self.edge.panel != Panel::Closed {
            self.close_edge_panel(cx);
        } else if self.edge.expanded {
            self.edge.fold();
        } else {
            return;
        }
        cx.notify();
    }

    /// Advances the edge to now: the latest input sample, its timers, its
    /// presence beside the main windows, and what it asks of the window
    /// system. Returns whether something still changes with time alone, so
    /// the edge steps again after [`EDGE_STEP_INTERVAL`].
    fn edge_step(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.edge_platform().window().is_none() {
            return false;
        }
        #[cfg(test)]
        {
            self.edge.steps += 1;
        }
        self.dock_edge_panel_frame(window, false, cx);

        #[cfg(feature = "edge-parity")]
        if let Some(config) = self.edge_platform().parity_config() {
            self.edge_apply_probe_config(&config, cx);
            if config.capture.is_some() {
                let config = config.clone();
                window.defer(cx, move |window, cx| {
                    edge::probe::capture(&config, window, cx)
                });
            }
            if config.fixtures {
                // The browser fixture has its pointer in blank space. Feed
                // the same neutral input through the ordinary owned window's
                // event path, so live desktop hover cannot alter the fixture.
                // This neither moves the system cursor nor sends OS input.
                let neutral = point(px(8.0), px(8.0));
                if window.mouse_position() != neutral {
                    window.defer(cx, move |window, cx| {
                        window.dispatch_event(
                            gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                                position: neutral,
                                pressed_button: None,
                                modifiers: Default::default(),
                            }),
                            cx,
                        );
                        window.refresh();
                    });
                }
            }
            self.edge_platform().show(window, true);
            cx.notify();
            return true;
        }
        let now = self.edge.now();
        let flash_count = self.edge.flashes.len();
        self.edge
            .flashes
            .retain(|_, at| now.saturating_sub(*at) < edge::animation::FLASH_MS);
        if self.edge.flashes.len() != flash_count {
            cx.notify();
        }
        if !matches!(self.edge.panel, Panel::List { .. })
            && !self.edge.panel_presence.contains("list")
        {
            self.edge.held_list = None;
        }
        let presence = self
            .edge
            .settle_presence(self.edge_platform().main_in_front());
        self.edge_platform().show(window, self.edge.can_paint());
        if presence {
            if self.edge.hidden {
                self.edge_voice_cancel(cx);
                self.edge.talk = model::Talk::Idle;
            }
            self.edge_platform().show(window, self.edge.can_paint());
            cx.notify();
        }
        if self.edge.since_start().as_millis() < 40 {
            self.edge_platform().show(window, self.edge.can_paint());
        }
        let Some(sample) = self.edge.input else {
            return self.edge.has_timed_work();
        };
        self.sample_edge_escape(sample, window, cx);
        if let Some(kind) = self
            .edge
            .chime
            .take()
            .filter(|_| self.edge.prefs.play_sounds && self.edge.can_show())
        {
            self.edge_platform()
                .play_sound(if kind == model::AttentionKind::Complete {
                    "complete"
                } else {
                    "question"
                });
        }
        self.edge_voice_events(cx);
        if let Some(gesture) = self.edge.gestures.sample(
            self.edge.now(),
            sample.keys,
            self.edge.talk.active() || self.edge_platform().capture_listening(cx),
        ) {
            if !self.edge.hidden || gesture == OptionGesture::Summon {
                self.edge_gesture(gesture, window, cx);
            }
        }
        let local = self
            .edge_platform()
            .local_cursor(window, sample.cursor)
            .unwrap_or((0.0, 0.0));
        let moved = self.edge.last_cursor.replace(sample.cursor) != Some(sample.cursor);
        let regions = if self.edge.can_show() {
            let mut regions = self.edge.regions.clone();
            regions.extend(self.edge.measured_regions.borrow().iter().cloned());
            regions
        } else {
            Vec::new()
        };
        let pointer = model::hit(&regions, local).map(str::to_owned);
        let press = self.edge.press.sample(sample.button, pointer.is_some());
        let held = press.held;
        let on_toolbar = model::on_toolbar(&regions, local);
        match self.edge.drag.sample(
            sample.button,
            sample.cursor,
            on_toolbar,
            self.edge.prefs.edge_y,
        ) {
            model::DragStep::Idle => {}
            model::DragStep::Move(offset) => {
                let height = f32::from(window.viewport_size().height);
                self.edge.prefs.edge_y = model::clamp_y(offset, height, self.edge.toolbar_height);
                cx.notify();
            }
            model::DragStep::Drop => {
                self.edge.prefs.side = self.edge_platform().drop_side(window);
                self.dock_edge_panel_frame(window, true, cx);
                self.edge_save_preferences(cx);
                cx.notify();
            }
        }
        let dragging = self.edge.drag.dragging();
        let touched = held || pointer.is_some() || dragging;
        self.edge_platform()
            .take_pointer(window, self.edge.can_show() && touched);
        self.edge_platform().set_layer(
            window,
            model::Layer::of(
                self.edge.can_show(),
                touched,
                self.edge.expanded || self.edge.talk.active(),
            ),
        );
        let typing = window.is_window_active()
            && (self.native_text_input_focused(window, cx)
                || self.fluid_text_input_focused(window, cx));
        self.edge_platform().text_entry(
            window,
            typing,
            self.edge.can_show() && (self.edge.expanded || self.edge.panel != Panel::Closed),
        );
        match (press.began, pointer.as_deref()) {
            (Some(model::Began::Outside), _)
                if self.edge.expanded && !self.edge.talk.active() && !dragging =>
            {
                if self.edge.press_outside() {
                    cx.notify();
                }
            }
            (Some(model::Began::OnEdge), Some(id)) => {
                if let Some(session) = self.edge.press_on_edge(id) {
                    self.edge_open_session(session, cx);
                }
                cx.notify();
            }
            _ => {}
        }
        // While dragging, the toolbar travels under the pointer; hovering its
        // dots must not peek sessions or open the list.
        if !dragging && (pointer != self.edge.pointer || moved) {
            // Toolbar buttons and tiles fill while the pointer is on them.
            if pointer != self.edge.pointer {
                cx.notify();
            }
            // The usable screen area can change without a display event
            // (the Dock moved or resized): arriving at the edge docks again.
            if self.edge.pointer.is_none() && pointer.is_some() {
                self.dock_edge_panel_frame(window, true, cx);
            }
            self.edge.pointer = pointer.clone();
            if moved && !pointer.as_deref().is_some_and(|id| id.starts_with("row:")) {
                self.edge.aim.point(
                    edge::preview::Point {
                        x: local.0,
                        y: local.1,
                        at: self.edge.now(),
                    },
                    None,
                    self.edge.preview.as_deref(),
                    None,
                );
            }
            self.edge
                .notices
                .hold(pointer.as_deref() == Some("notice"), self.edge.now());
            if moved {
                if let Some(page) = pointer.as_deref().and_then(model::SettingsPage::from_hit) {
                    self.edge.settings_page = Some(page);
                    cx.notify();
                }
                if let Some(id) = pointer.as_deref().and_then(|id| id.strip_prefix("tile:")) {
                    if matches!(
                        self.edge.panel,
                        Panel::Closed | Panel::Peek(_) | Panel::List { held: false }
                    ) {
                        self.edge_peek(id.into(), cx);
                    }
                } else if pointer.as_deref() == Some("all")
                    && matches!(self.edge.panel, Panel::Closed | Panel::Peek(_))
                {
                    self.edge.panel = Panel::List { held: false };
                    cx.notify();
                } else if let Some(id) = pointer.as_deref().and_then(|id| id.strip_prefix("row:")) {
                    if matches!(self.edge.panel, Panel::List { .. })
                        && self.edge.customize.is_none()
                    {
                        let near = self.edge.preview_rect.map(|rect| edge::preview::NearEdge {
                            x: if self.edge.prefs.side == Side::Left {
                                rect.x
                            } else {
                                rect.x + rect.width
                            },
                            top: rect.y,
                            bottom: rect.y + rect.height,
                        });
                        if let Some(id) = self.edge.aim.point(
                            edge::preview::Point {
                                x: local.0,
                                y: local.1,
                                at: self.edge.now(),
                            },
                            Some(id),
                            self.edge.preview.as_deref(),
                            near,
                        ) {
                            self.edge_request_preview(&id, cx);
                        }
                    }
                } else if let Some(turn) = pointer
                    .as_deref()
                    .and_then(|id| id.strip_prefix("turn:"))
                    .and_then(|id| uuid::Uuid::parse_str(id).ok())
                {
                    if self.edge.preview_turn != Some(turn) {
                        self.edge.preview_turn = Some(turn);
                        if let Some(task) =
                            self.edge.preview.as_ref().and_then(|id| id.parse().ok())
                        {
                            self.api.request_task_session_preview(task, turn);
                        }
                        cx.notify();
                    }
                }
            }
            if self.edge.panel != Panel::Settings {
                let more = pointer.as_deref() == Some("more") && (moved || self.edge.more_open);
                if more != self.edge.more_open {
                    self.edge.more_open = more;
                    cx.notify();
                }
            }
            if model::keeps_hover(&self.edge.panel, pointer.as_deref()) {
                self.edge.delays.keep_hover();
            } else if self.edge.panel.transient() {
                let now = self.edge.now();
                self.edge.delays.leave_hover(now);
            }
        }
        if let Some(id) = self.edge.aim.rest(self.edge.now()) {
            self.edge_request_preview(&id, cx);
        }
        let now = self.edge.now();
        if touched {
            self.edge.delays.hold_collapse(now);
        }
        let delayed = self.edge.delays.poll(
            now,
            self.edge.panel.transient(),
            self.edge.panel == Panel::Closed && matches!(self.edge.talk, model::Talk::Idle),
        );
        if delayed.close_hover {
            self.edge.panel = Panel::Closed;
            self.edge.preview = None;
            cx.notify();
        }
        if delayed.collapse {
            self.edge.expanded = false;
            self.edge.more_open = false;
            cx.notify();
        }
        if !self.drafts_hydrated || !self.edge.database_ready {
            return self.edge.has_timed_work();
        }
        if !matches!(
            self.edge.panel,
            Panel::Session(_) | Panel::Unread | Panel::NewSession(_)
        ) {
            self.api.set_card_stats_scope("edge", None);
            self.session_cards.active_card = None;
        }
        if self.edge_frozen() != self.edge.last_frozen {
            self.edge_refresh_dots(cx);
        }
        let dots = &self.edge.dots;
        let now = self.edge.now();
        let old_notice = self.edge.notices.shown.clone();
        self.edge.notices.advance(now, |notice| {
            let task = dots.iter().find(|dot| dot.id == notice.task);
            model::notice_state(task, notice.kind)
        });
        if old_notice != self.edge.notices.shown {
            cx.notify();
        }
        if self.edge.advance_talk(now) {
            cx.notify();
        }
        self.edge.has_timed_work()
    }

    /// The edge holds its slots still while the pointer is on it or a
    /// panel is open.
    fn edge_frozen(&self) -> bool {
        self.edge.pointer.is_some() || self.edge.panel != Panel::Closed
    }

    /// Takes changed session data into the edge: the UI database its slots
    /// live in, read watermarks other windows published, then its dots,
    /// slots and unread list. Runs when the window's feed or another
    /// window's read state changes.
    pub(super) fn edge_apply_data(&mut self, cx: &mut Context<Self>) {
        if !self.is_edge() {
            return;
        }
        let mut changed = false;
        if let Some(database) = self.api.ui_database() {
            if !self.edge.database_ready || self.edge.database != database {
                self.edge.database = database;
                self.edge.database_ready = true;
                self.edge.slots = None;
                self.edge.slots_hydrated = false;
                changed = true;
                cx.notify();
            }
        }
        crate::session_read_state::merge_shared(&mut self.draft_ui_state);
        if !self.drafts_hydrated || !self.edge.database_ready {
            return;
        }
        if !self.edge.slots_hydrated {
            if let Some(database) = &self.edge.database {
                self.edge.slots = self
                    .draft_ui_state
                    .get(&model::slots_key(database))
                    .and_then(model::Slots::parse);
            }
            self.edge.slots_hydrated = true;
            changed = true;
        }
        changed |= self.edge_refresh_dots(cx);
        if changed {
            self.wake_edge();
        }
    }

    /// Rebuilds the dots from the session list and settles the slots and
    /// the unread list against them. Returns whether any edge state changed.
    fn edge_refresh_dots(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        let frozen = self.edge_frozen();
        let dots = self.edge_dots(cx);
        let listed = dots.iter().map(|dot| dot.id.clone()).collect::<Vec<_>>();
        let next = model::Slots::next(self.edge.slots.as_ref(), &dots, frozen, &listed);
        if self.edge.slots.as_ref() != Some(&next) {
            if let Some(database) = &self.edge.database {
                self.api
                    .set_ui_value(model::slots_key(database), serde_json::to_value(&next).ok());
            }
            self.edge.slots = Some(next);
            changed = true;
            cx.notify();
        }
        let results = crate::session_preferences::inbox_scope(&self.draft_ui_state)
            == crate::inbox::InboxScope::DecisionsAndResults;
        let waiting = dots
            .iter()
            .filter(|dot| match dot.status {
                Status::Waiting => true,
                Status::Done => results,
                _ => false,
            })
            .map(|dot| dot.id.clone())
            .collect::<Vec<_>>();
        if self.edge.panel != Panel::Unread {
            if self.edge.unread != waiting || self.edge.unread_cursor != 0 {
                self.edge.unread = waiting;
                self.edge.unread_cursor = 0;
                changed = true;
            }
        } else {
            let before = self.edge.unread.len();
            self.edge.unread.retain(|id| listed.contains(id));
            changed |= self.edge.unread.len() != before;
            for id in waiting {
                if !self.edge.unread.contains(&id) {
                    self.edge.unread.push(id);
                    changed = true;
                }
            }
        }
        if self.edge.dots != dots || self.edge.last_frozen != frozen {
            self.edge.dots = dots;
            self.edge.last_frozen = frozen;
            changed = true;
        }
        changed
    }

    fn edge_request_preview(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Ok(task_id) = id.parse::<TaskId>() {
            if let Some(task) = self.sessions.read(cx).display_task(task_id) {
                let same = self.edge.preview.as_deref() == Some(id);
                if !same {
                    self.edge.preview_turn = None;
                }
                self.edge.preview = Some(id.into());
                if same
                    && self
                        .sessions
                        .read(cx)
                        .task_previews()
                        .get(&task_id)
                        .is_some_and(|preview| {
                            preview.updated_at == task.updated_at.to_rfc3339()
                                && preview.awaiting_input == task.awaiting_input
                        })
                {
                    return;
                }
                self.api.request_task_preview(TaskPreviewKey {
                    task_id,
                    updated_at: task.updated_at.to_rfc3339(),
                    awaiting_input: task.awaiting_input,
                });
                self.sidebar_preview_target = Some(task_id);
                cx.notify();
            }
        }
    }
    /// Puts the edge in one of the states the edge performance scenario
    /// measures, through the same calls a pointer or click would make.
    pub(super) fn edge_show_performance_state(
        &mut self,
        state: &str,
        task: TaskId,
        cx: &mut Context<Self>,
    ) {
        match state {
            "collapsed" => {
                self.close_edge_panel(cx);
                self.edge.expanded = false;
            }
            "toolbar" => {
                self.close_edge_panel(cx);
                self.edge.expanded = true;
            }
            "list" => self.edge.open_panel(Panel::List { held: true }),
            "preview" => self.edge_peek(task.to_string(), cx),
            "session" => self.edge_open_session(task.to_string(), cx),
            _ => {}
        }
        cx.notify();
    }

    fn edge_peek(&mut self, id: String, cx: &mut Context<Self>) {
        self.edge_request_preview(&id, cx);
        self.edge.open_panel(Panel::Peek(id));
        cx.notify();
    }

    pub(super) fn edge_open_session(&mut self, id: String, cx: &mut Context<Self>) {
        if self.edge_current_task().as_deref() != Some(id.as_str()) {
            self.reset_edge_side_panel(cx);
        }
        if let Ok(task_id) = id.parse::<TaskId>() {
            if self.sessions.read(cx).display_task(task_id).is_some() {
                self.prepare_session_card(
                    "edge",
                    super::session_cards::SessionCardTarget::Session(task_id),
                    cx,
                );
                self.edge.open_panel(Panel::Session(id));
                self.mark_card_viewed(task_id, cx);
                self.edge.expanded = true;
                cx.notify();
            }
        }
    }
    /// Opens a new-session card. Without a project the card waits for the
    /// backend to resolve the general project; [`Self::apply_general_chat_result`]
    /// then calls back here with its id, so the card's composer takes focus
    /// on every path.
    pub(super) fn edge_new_session(&mut self, project: Option<String>, cx: &mut Context<Self>) {
        self.reset_edge_side_panel(cx);
        if let Some(id) = project.as_ref().and_then(|id| id.parse().ok()) {
            self.begin_project_session_card("edge", id, cx);
        } else {
            self.session_cards.active_card = None;
            self.open_general_chat(cx);
        }
        self.edge.open_panel(Panel::NewSession(project));
        self.edge.expanded = true;
        cx.notify();
    }

    fn edge_gesture(
        &mut self,
        gesture: OptionGesture,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edge.capture_open {
            self.edge_platform().capture_gesture(gesture, cx);
            return;
        }
        match gesture {
            OptionGesture::Summon if self.edge.hidden => {
                if let Some(id) =
                    model::next_needs_user(&self.edge.unread, self.edge.last_main_opened.as_deref())
                        .map(str::to_owned)
                {
                    self.edge.last_main_opened = Some(id.clone());
                    self.edge_open_main(&id, cx);
                }
            }
            OptionGesture::Summon if self.edge.talk.active() => self.edge_end_talk(cx),
            OptionGesture::Summon => {
                if self.edge.expanded || self.edge.panel != Panel::Closed {
                    self.edge.fold();
                } else if self.edge.unread.is_empty() {
                    self.edge.expanded = true;
                    self.edge.open_panel(Panel::List { held: true });
                } else {
                    self.edge.expanded = true;
                    self.edge_open_unread(cx);
                }
                if self.edge.expanded {
                    crate::activation::window(window);
                    window.focus(&self.focus, cx);
                }
                cx.notify();
            }
            OptionGesture::HoldStart => self.edge_begin_talk(None, cx),
            OptionGesture::HoldEnd | OptionGesture::Send => self.edge_end_talk(cx),
        }
    }

    /// The Unread card from its first session, with nothing beside it.
    pub(super) fn edge_open_unread(&mut self, cx: &mut Context<Self>) {
        self.reset_edge_side_panel(cx);
        self.edge.open_panel(Panel::Unread);
        self.edge_step_unread(0, cx);
    }

    /// Paging to another session closes its panel (`edge_open_session`).
    pub(super) fn edge_step_unread(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.edge.unread.is_empty() {
            self.edge.open_panel(Panel::List { held: true });
            return;
        }
        self.edge.unread_cursor = (self.edge.unread_cursor as isize + delta)
            .rem_euclid(self.edge.unread.len() as isize) as usize;
        if let Some(id) = self.edge.unread.get(self.edge.unread_cursor).cloned() {
            let help = self.edge.help;
            self.edge_open_session(id, cx);
            self.edge.help = help;
            self.edge.panel = Panel::Unread;
        }
    }

    fn edge_step_list(&mut self, delta: isize, cx: &mut Context<Self>) {
        let stops = self
            .edge
            .held_list
            .iter()
            .flatten()
            .flat_map(|section| {
                let unfolded = self.edge.unfolded.contains(&section.key);
                section
                    .ids
                    .iter()
                    .filter(move |id| unfolded || section.preview.contains(id))
                    .cloned()
            })
            .collect::<Vec<_>>();
        if stops.is_empty() {
            return;
        }
        let before = self
            .edge
            .preview
            .as_ref()
            .and_then(|id| stops.iter().position(|stop| stop == id));
        let next = before
            .map(|index| (index as isize + delta).rem_euclid(stops.len() as isize) as usize)
            .unwrap_or(if delta < 0 { stops.len() - 1 } else { 0 });
        self.edge_request_preview(&stops[next], cx);
    }

    fn edge_open_main(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(task) = self.edge_backend_task(id, cx) else {
            return;
        };
        let target = SessionNotificationTarget {
            project_id: task.project_id.to_string(),
            task_id: task.id.to_string(),
            reveal: None,
        };
        self.show_in_main_window(ShellRoute::Session(target), cx);
    }

    /// Opens `route` in the main workspace window, out of the edge.
    pub(super) fn show_in_main_window(&self, route: ShellRoute, cx: &mut Context<Self>) {
        self.lifecycle(
            ui_core::host::Lifecycle::ShowInMainWindow {
                route: route.to_route(),
            },
            cx,
        );
    }

    pub(crate) fn edge_attention(
        &mut self,
        notification: crate::task_notifications::TaskNotification,
        kind: model::AttentionKind,
        cx: &mut Context<Self>,
    ) {
        let id = self
            .sessions
            .read(cx)
            .backend_tasks()
            .iter()
            .find(|task| {
                task.slug.as_deref() == Some(&notification.target.task_id)
                    || task.id.to_string() == notification.target.task_id
            })
            .map(|task| task.id.to_string())
            .unwrap_or(notification.target.task_id);
        let viewed = matches!(&self.edge.panel,Panel::Session(task) if task==&id)
            || (self.edge.panel == Panel::Unread
                && self.edge.unread.get(self.edge.unread_cursor) == Some(&id));
        if viewed {
            return;
        }
        if self.edge.chime != Some(model::AttentionKind::Question) {
            self.edge.chime = Some(if kind == model::AttentionKind::Complete {
                kind
            } else {
                model::AttentionKind::Question
            });
        }
        if !self.edge.expanded
            && self.edge.panel == Panel::Closed
            && kind != model::AttentionKind::Complete
        {
            self.edge.notices.enqueue(model::Notice {
                task: id,
                kind,
                at: self.edge.now(),
            });
            cx.notify();
        }
    }

    /// Stores the edge's preferences; every window observing them repaints.
    pub(super) fn edge_save_preferences(&mut self, cx: &mut Context<Self>) {
        let prefs = self.edge.prefs.clone();
        cx.update_global::<edge::SharedPreferences, _>(|shared, _| {
            shared.0.update(|stored| *stored = prefs)
        });
    }

    /// Where the edge docks, as the windows share it.
    pub(super) fn edge_side(&self, cx: &App) -> Side {
        cx.global::<edge::SharedPreferences>()
            .0
            .read(|prefs| prefs.side)
    }

    /// Starts a voice gesture through the host; `false` where the host
    /// cannot dictate.
    fn edge_voice_start(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.voice_supported() {
            return false;
        }
        let (owner, generation) = self.edge.voice.begin(&self.window_id);
        self.voice(
            ui_core::host::VoiceCommand::Start {
                owner,
                generation,
                language: None,
                live: true,
            },
            cx,
        );
        true
    }

    /// Ends the voice gesture, if one is live.
    pub(super) fn edge_voice_cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(owner) = self.edge.voice.cancel() {
            self.voice(ui_core::host::VoiceCommand::Cancel { owner }, cx);
        }
    }

    pub(super) fn edge_begin_talk(&mut self, target: Option<Target>, cx: &mut Context<Self>) {
        let target = target.unwrap_or_else(|| {
            self.edge.panel.target(
                self.edge
                    .unread
                    .get(self.edge.unread_cursor)
                    .map(String::as_str),
            )
        });
        if !self.edge.talk.begin(target) {
            return;
        }
        self.edge.open_panel(Panel::Closed);
        if !self.edge_voice_start(cx) {
            self.edge.set_talk(model::Talk::Notice(
                "Voice input is not available in this build.".into(),
            ));
        }
        cx.notify();
    }
    fn edge_end_talk(&mut self, cx: &mut Context<Self>) {
        match self.edge.talk {
            model::Talk::Starting(_) => {
                self.edge_voice_cancel(cx);
                self.edge.talk = model::Talk::Idle;
                self.edge.delays.schedule_collapse(self.edge.now());
            }
            model::Talk::Listening { .. } => {
                if let Some(owner) = self.edge.voice.stop() {
                    self.voice(ui_core::host::VoiceCommand::Stop { owner }, cx);
                }
                if self.edge.prefs.play_sounds {
                    self.edge_platform().play_sound("stop");
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn edge_voice_events(&mut self, cx: &mut Context<Self>) {
        use edge::voice::Event;
        for event in self.edge.voice.drain() {
            match event {
                Event::Listening => {
                    self.edge.talk.started();
                    if self.edge.prefs.play_sounds {
                        self.edge_platform().play_sound("start");
                    }
                }
                Event::Partial(text) => self.edge.talk.hear(text),
                Event::Levels(levels) => {
                    self.edge.pending_levels.extend(levels);
                    while self.edge.pending_levels.len() > 6 {
                        self.edge.pending_levels.pop_front();
                    }
                }
                Event::Stopped(text) => {
                    if let Some((target, text)) = self.edge.talk.end(&text) {
                        self.edge_send(target, text, None, cx);
                    } else {
                        let now = self.edge.now();
                        self.edge.delays.schedule_collapse(now);
                    }
                    self.edge_voice_cancel(cx);
                    self.edge.levels.clear();
                    self.edge.pending_levels.clear();
                }
                Event::Blocked => {
                    self.edge.set_talk(model::Talk::Notice(
                        "Allow microphone access in System Settings to talk to a session.".into(),
                    ));
                }
                Event::ModelMissing => {
                    self.edge.set_talk(model::Talk::Notice(
                        "Download the voice model from this toolbar's Settings to talk.".into(),
                    ));
                }
                Event::Unavailable(reason) | Event::Failed(reason) => {
                    self.edge.set_talk(model::Talk::Notice(reason));
                }
            }
            cx.notify();
        }
        let now = self.edge.clock.monotonic();
        // Levels play at the pace the meter makes them (one per audio frame),
        // however often this runs.
        let elapsed = now
            .saturating_duration_since(self.edge.level_at)
            .as_secs_f64();
        let due = (elapsed / domain_rules::voice_level::FRAME_SECONDS) as usize;
        if due > 0 {
            self.edge.level_at = now;
            let played = due.min(self.edge.pending_levels.len());
            self.edge
                .levels
                .extend(self.edge.pending_levels.drain(..played));
            let excess = self.edge.levels.len().saturating_sub(4);
            self.edge.levels.drain(..excess);
            if played > 0 {
                cx.notify();
            }
        }
    }

    pub fn edge_send(
        &mut self,
        target: Target,
        text: String,
        png: Option<Vec<u8>>,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.backend() else {
            self.edge.set_talk(model::Talk::Notice(
                "The local server is not connected.".into(),
            ));
            cx.notify();
            return;
        };
        let title = match &target {
            Target::Session(id) => self
                .edge_backend_task(id, cx)
                .map(|task| task.title.clone()),
            Target::NewSession(_) => None,
        }
        .unwrap_or_else(|| self.text(T::NewChat).to_owned());
        let now = self.edge.now();
        self.edge.set_talk(model::Talk::Sent {
            text: text.clone(),
            title,
            until: now + model::SENT_SHOWN_MS,
        });
        self.edge.delays.cancel_collapse();
        cx.notify();
        cx.spawn(async move |shell, cx| {
            let result = edge::send::send(&backend, target, text, png.into_iter().collect()).await;
            let _ = shell.update(cx, |shell, cx| {
                match result {
                    Ok(_) => {
                        if shell.edge.prefs.play_sounds {
                            shell.edge_platform().play_sound("send");
                        }
                    }
                    Err(error) => shell.edge.set_talk(model::Talk::Notice(error.to_string())),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn edge_capture(
        &mut self,
        target: Option<Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edge.capture_open || self.edge.talk.active() {
            return;
        }
        let target = target.unwrap_or_else(|| {
            self.edge.panel.target(
                self.edge
                    .unread
                    .get(self.edge.unread_cursor)
                    .map(String::as_str),
            )
        });
        self.edge.dismiss_panel();
        self.edge.delays.cancel_collapse();
        let help = self.edge_capture_help();
        match self
            .edge_platform()
            .open_capture(cx.weak_entity(), target, help, window, cx)
        {
            Ok(()) => {
                self.edge.capture_open = true;
                self.edge_platform().show(window, false);
            }
            Err(error) => {
                self.edge.set_talk(model::Talk::Notice(error.to_string()));
                self.edge.expanded = true;
            }
        }
        cx.notify();
    }

    pub(super) fn render_edge(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        #[cfg(target_os = "macos")]
        window.set_css_root_raster_tile_limit(Some(edge::style::CSS_ROOT_TEXTURE_LIMIT));
        let _scope = p::EdgeScope::enter();
        self.edge.display_scale = window.scale_factor();
        self.edge
            .animate(|a| a.begin_frame_at(self.edge.animation_now()));
        #[cfg(feature = "edge-parity")]
        if let Some(config) = &self.edge.parity_config {
            self.edge.animate(|animations| {
                animations.paused = true;
                animations.elapsed_overrides = std::collections::BTreeMap::from([
                    ("finite/".into(), 1000.0),
                    ("ring/".into(), config.clock_ms as f64),
                    ("cycle/".into(), config.clock_ms as f64),
                ]);
                animations
                    .elapsed_overrides
                    .extend(config.elapsed_ms.clone());
            });
        }
        self.ensure_approval_focus_notifications(window, cx);
        let document = DocumentScope::current().unwrap_or_else(|| self.document_selection.clone());
        document.borrow_mut().begin_frame();
        let _scope = DocumentScope::enter(document);
        self.surfaces.begin_frame();
        let frame = window.viewport_size();
        let width = f32::from(frame.width);
        let height = f32::from(frame.height);
        let expanded = self.edge.expanded || self.edge.panel != Panel::Closed;
        let slots = self
            .edge
            .slots
            .as_ref()
            .map(|slots| slots.slots.clone())
            .unwrap_or_default();
        let slot_heights = self
            .edge
            .slot_heights(&slots, expanded)
            .into_iter()
            .map(|h| edge::style::css_px(h, self.edge.display_scale))
            .collect::<Vec<_>>();
        let capsule_height = edge::style::capsule_height_with_slots(&slot_heights, expanded);
        let center = 42.0 + capsule_height.round() / 2.0;
        let growing = slot_heights
            .iter()
            .any(|h| *h < if expanded { 34.0 } else { 15.0 });
        let anchor_center = if growing && !self.edge.animate(|a| a.paused) {
            self.edge.capsule_center.unwrap_or(center)
        } else {
            center
        };
        if !growing {
            self.edge.capsule_center = Some(center);
        }
        let toolbar_height = 41.5 + capsule_height + 109.0;
        self.edge.toolbar_height = toolbar_height;
        // offsetTop in the browser rounds 41.5 to 42 before anchoring.
        let y = height / 2.0 - anchor_center
            + model::clamp_y(self.edge.prefs.edge_y, height, toolbar_height);
        let left = self.edge.prefs.side == Side::Left;
        let x = if left {
            edge::style::DOCK_EDGE
        } else {
            width - edge::style::DOCK_WIDTH - edge::style::DOCK_EDGE
        };
        self.edge.regions.clear();
        let previous_regions = self.edge.measured_regions.borrow().clone();
        self.edge.measured_regions.borrow_mut().clear();
        let previous_boxes = self.edge.measured_boxes.borrow().clone();
        self.edge.measured_boxes.borrow_mut().clear();
        #[cfg(feature = "edge-parity")]
        self.edge.layout_regions.borrow_mut().clear();
        self.edge.regions.push(HitRegion {
            rect: Rect {
                x: if left {
                    0.0
                } else if expanded {
                    x
                } else {
                    width - 12.0
                },
                y: if expanded { y } else { y + 41.5 },
                width: if expanded { 42.0 } else { 12.5 },
                height: if expanded {
                    toolbar_height
                } else {
                    capsule_height
                },
            },
            id: "toolbar".into(),
        });
        self.edge.take_generation();
        let toolbar = self.edge_toolbar_chrome(x, y, expanded, &slots, &slot_heights, cx);
        let mut root = div()
            .pixel_snap_border()
            .key_context("ChroWorkspace")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .font(p::ui_font())
            .css_letter_spacing(px(-0.096))
            .text_size(px(12.0))
            .line_height(relative(1.5))
            .text_color(edge::style::ink())
            .on_action(cx.listener(Self::on_system_select_all))
            .on_action(cx.listener(Self::on_system_copy))
            .on_action(cx.listener(Self::on_system_cut))
            .on_action(cx.listener(Self::on_system_paste))
            .on_action(cx.listener(
                |shell, _: &crate::workspace_actions::CloseActiveTab, _, cx| {
                    shell.close_edge_panel(cx);
                    cx.stop_propagation();
                },
            ))
            .on_action(
                cx.listener(|shell, _: &crate::workspace_actions::CloseWindow, _, cx| {
                    shell.close_edge_panel(cx);
                    cx.stop_propagation();
                }),
            )
            .capture_key_up(cx.listener(|shell, event: &gpui::KeyUpEvent, _, _| {
                if event.keystroke.key.eq_ignore_ascii_case("escape") {
                    shell.edge.escape.key_up();
                }
            }))
            .on_key_down(cx.listener(|shell, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                let composing = shell.edge_composing(window, cx);
                if composing {
                    return;
                }
                if key.eq_ignore_ascii_case("escape") {
                    if !event.is_held && shell.edge.escape.key_down() && shell.edge.can_show() {
                        shell.handle_edge_escape(event, window, cx);
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                if shell.handle_dictation_key(event, window, cx) {
                    return;
                }
                if let Some(tab_id) = shell.session_cards.active_card {
                    let covered = shell
                        .card_surface(tab_id)
                        .is_some_and(|surface| surface.cover.is_some());
                    let context = crate::inbox::KeyContext {
                        editable: shell.native_text_input_focused(window, cx)
                            || shell.fluid_text_input_focused(window, cx),
                        in_panel: shell.focus.contains_focused(window, cx),
                        on_page: window.focused(cx).is_none(),
                        covered,
                    };
                    let mods = event.keystroke.modifiers;
                    if let Some(action) = crate::inbox::key_action(
                        key,
                        mods.platform || mods.control || mods.alt,
                        composing,
                        context,
                    ) {
                        use crate::inbox::KeyAction;
                        match action {
                            KeyAction::Previous => shell.edge_step_unread(-1, cx),
                            KeyAction::Next => shell.edge_step_unread(1, cx),
                            KeyAction::Help => shell.toggle_card_cover(
                                tab_id,
                                super::session_cards::CardCover::Help,
                                cx,
                            ),
                            KeyAction::Blur => shell.focus.focus(window, cx),
                            KeyAction::Uncover => {
                                if let Some(surface) = shell
                                    .session_cards
                                    .surfaces
                                    .values_mut()
                                    .find(|surface| surface.tab.id == tab_id)
                                {
                                    surface.cover = None;
                                }
                            }
                            KeyAction::Close => shell.close_edge_panel(cx),
                        }
                        cx.notify();
                        window.prevent_default();
                        cx.stop_propagation();
                        return;
                    }
                    if shell.handle_question_approval_key(event, window, cx)
                        || shell.handle_active_approval_key(event, window, cx)
                    {
                        window.prevent_default();
                        cx.stop_propagation();
                        return;
                    }
                }
                if shell.edge.customize.is_none()
                    && !event.keystroke.modifiers.platform
                    && !event.keystroke.modifiers.control
                    && window.focused(cx).as_ref() == Some(&shell.focus)
                {
                    match key {
                        "j" | "down" => {
                            if matches!(shell.edge.panel, Panel::List { .. })
                                && shell.edge.customize.is_none()
                            {
                                shell.edge_step_list(1, cx)
                            } else {
                                shell.edge_step_unread(1, cx)
                            }
                        }
                        "k" | "up" => {
                            if matches!(shell.edge.panel, Panel::List { .. })
                                && shell.edge.customize.is_none()
                            {
                                shell.edge_step_list(-1, cx)
                            } else {
                                shell.edge_step_unread(-1, cx)
                            }
                        }
                        "enter" | "return" => {
                            if let Some(id) = shell.edge.preview.clone() {
                                shell.edge_open_session(id, cx);
                            }
                        }
                        "?" => {
                            shell.edge.help = !shell.edge.help;
                            cx.notify();
                        }
                        _ => {}
                    }
                }
            }));
        if let Some(notice) = self.session_cards.side_panel.notice.clone() {
            root = root.child(
                div()
                    .absolute()
                    .bottom(px(24.0))
                    .left(px(width / 2.0 - 260.0))
                    .w(px(520.0))
                    .p(px(12.0))
                    .rounded(px(8.0))
                    .bg(p::card_bg())
                    .border_1()
                    .border_color(p::warning())
                    .child(notice),
            );
        }
        let now = self.edge.now();
        let fly_wanted = (self.edge.panel == Panel::Settings)
            .then_some(self.edge.settings_page)
            .flatten();
        self.edge.fly_presence.update(fly_wanted, now);
        let preview_wanted = matches!(self.edge.panel, Panel::List { .. })
            .then(|| self.edge.preview.clone())
            .flatten();
        self.edge.preview_presence.update(preview_wanted, now);
        if !matches!(self.edge.panel, Panel::List { .. }) {
            self.edge.customize = None;
        }
        self.edge
            .customize_presence
            .update(self.edge.customize.map(|_| ()), now);
        let layers = self
            .edge
            .panel_presence
            .update(&self.edge.panel, self.edge.now());
        for layer in layers {
            let panel = layer.shown.clone();
            let content = self.edge_panel_content(&panel, window, cx);
            let list_height = if matches!(panel, Panel::List { .. }) {
                let sections = self
                    .edge
                    .held_list
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .map(|group| {
                        let unfolded = self.edge.unfolded.contains(&group.key);
                        let count = group
                            .ids
                            .iter()
                            .filter(|id| unfolded || group.preview.contains(id))
                            .filter(|id| {
                                self.edge_backend_task(id, cx).is_some_and(|task| {
                                    task.status != TaskStatus::Cancelled
                                        && task.archived_at.is_none()
                                })
                            })
                            .count();
                        (&group.header, count, group.ids.len() > group.preview.len())
                    })
                    .collect::<Vec<_>>();
                Some(
                    edge::style::list_height(&sections, self.edge.display_scale).min(height - 16.0),
                )
            } else {
                None
            };
            let panel_width = (match panel {
                Panel::List { .. } => edge::style::LIST_WIDTH,
                Panel::Settings => edge::style::SETTINGS_WIDTH,
                Panel::Peek(_) => edge::preview::layout(width, false, false).0,
                _ => edge::style::SESSION_CARD_WIDTH,
            })
            .min((width - 70.0).max(240.0));
            let fixed_height = matches!(
                panel,
                Panel::Session(_) | Panel::Unread | Panel::NewSession(_) | Panel::List { .. }
            );
            let measured_height = self
                .edge
                .panel_boxes
                .borrow()
                .get(layer.slot)
                .map(|rect| rect.height);
            let panel_height = (panel == Panel::Settings)
                .then_some(190.0)
                .or(list_height)
                .or(measured_height.filter(|_| !fixed_height))
                .unwrap_or_else(|| {
                    let expanded = matches!(
                        panel,
                        Panel::Session(_) | Panel::Unread | Panel::NewSession(_)
                    ) && self
                        .session_cards
                        .active_card
                        .and_then(|tab| self.active_approval_for_tab(tab, cx))
                        .is_some_and(|prompt| {
                            !self
                                .session_ui
                                .approval_collapsed
                                .contains(prompt.approval_id())
                        });
                    let height = session_panel_height_for(height, expanded);
                    if matches!(panel, Panel::Peek(_)) {
                        height.min(460.0)
                    } else {
                        height
                    }
                });
            let anchor = if panel == Panel::Settings {
                let more_top = (41.5 + capsule_height + 7.5 + 60.0 + 7.5).round();
                y + more_top + 256.0 - panel_height
            } else if let Panel::Peek(ref id) = panel {
                previous_regions
                    .iter()
                    .find(|region| region.id == format!("tile:{id}"))
                    .map(|region| region.rect.y + 0.5 + region.rect.height / 2.0 - 22.0)
                    .unwrap_or(y + 42.0)
            } else if matches!(panel, Panel::List { .. }) {
                y + 42.0
            } else {
                y
            };
            let panel_y = if let Panel::Peek(ref id) = panel {
                let bottom = previous_regions
                    .iter()
                    .find(|r| r.id == format!("tile:{id}"))
                    .map(|r| r.rect.y + 0.5 + r.rect.height)
                    .unwrap_or(anchor + 22.0);
                edge::preview::top(anchor, bottom, panel_height, height)
            } else {
                anchor.min(height - panel_height - 8.0).max(8.0)
            };
            // `.edge-panel-slot[data-slot=peek][data-placed]` moves between
            // tiles on the panel spring. Its first measured placement is immediate.
            let panel_y = if matches!(panel, Panel::Peek(_)) && measured_height.is_some() {
                edge::style::css_px(
                    self.edge.animate(|a| {
                        a.transition(
                            "finite/panel/peek/top",
                            panel_y as f64,
                            panel_y as f64,
                            edge::animation::Timing::new(
                                "panel-move",
                                edge::animation::Curve::Spring,
                            ),
                        )
                    }),
                    self.edge.display_scale,
                )
            } else {
                panel_y
            };
            let panel_offset =
                edge::style::DOCK_EDGE + edge::style::DOCK_WIDTH + edge::style::CARD_GAP;
            let panel_x = if left {
                panel_offset
            } else {
                width - panel_offset - panel_width
            };
            if layer.on {
                self.edge.regions.push(HitRegion {
                    rect: Rect {
                        x: panel_x,
                        y: panel_y,
                        width: panel_width,
                        height: panel_height,
                    },
                    id: "panel".into(),
                });
                if let Panel::Peek(ref id) = panel {
                    let tile_bottom = previous_regions
                        .iter()
                        .find(|r| r.id == format!("tile:{id}"))
                        .map(|r| r.rect.y + 0.5 + r.rect.height)
                        .unwrap_or(panel_y);
                    self.edge.regions.push(HitRegion {
                        rect: Rect {
                            x: if left {
                                panel_x - edge::style::CARD_GAP
                            } else {
                                panel_x + panel_width
                            },
                            y: panel_y,
                            width: edge::style::CARD_GAP,
                            height: panel_height.max(tile_bottom - panel_y),
                        },
                        id: "preview".into(),
                    });
                }
            }
            let (panel_opacity, panel_scale, panel_translate) =
                self.edge_panel_motion(layer.slot, layer.on, layer.quick());
            let frame = div()
                .pixel_snap_border()
                .w(px(panel_width))
                .when(fixed_height, |d| d.h(px(panel_height)))
                .max_h(px(height - 16.0))
                .relative()
                .opacity(panel_opacity)
                .child(self.edge_panel_measure(layer.slot, layer.on))
                .rounded(px(edge::style::PANEL_RADIUS))
                .bg(edge::style::surface())
                .shadow(edge::style::shadows(true))
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(content);
            root = root.child(
                div()
                    .pixel_snap_border()
                    .absolute()
                    .left(px(panel_x))
                    .top(px(panel_y))
                    .w(px(panel_width))
                    .child(self.edge_geometry(format!("panel-slot:{}", layer.slot), layer.on))
                    .child(
                        gpui::transformed(frame)
                            .css_axis_coordinates()
                            .composited()
                            .local_shadow_coordinates()
                            .local_paint_coordinates()
                            .raster_shadows(edge::style::shadows(true))
                            .origin(point(if left { 0.0 } else { 1.0 }, 0.0))
                            .scale(size(panel_scale, panel_scale))
                            .translate_precise(point(panel_translate, 0.0)),
                    ),
            );
            if layer.on
                && matches!(
                    panel,
                    Panel::Session(_) | Panel::Unread | Panel::NewSession(_)
                )
                && self.session_cards.side_panel.is_open()
            {
                let available = if left {
                    width - panel_x - panel_width - edge::style::FRAME_SHADOW_ROOM
                } else {
                    panel_x - edge::style::FRAME_SHADOW_ROOM
                };
                let side_width = edge::style::SIDE_PANEL_WIDTH
                    .min((available - edge::style::SIDE_PANEL_GAP).max(0.0));
                let side_x = if left {
                    panel_x + panel_width + edge::style::SIDE_PANEL_GAP
                } else {
                    panel_x - side_width - edge::style::SIDE_PANEL_GAP
                };
                self.edge.regions.push(HitRegion {
                    rect: Rect {
                        x: side_x,
                        y: panel_y,
                        width: side_width,
                        height: panel_height,
                    },
                    id: "edge-side-panel".into(),
                });
                let side = self.render_edge_side_panel(cx);
                // A retained viewer layer needs rounded coverage too; overflow
                // alone only masks its rectangular GPUI content bounds.
                let side = gpui::transformed(side).composited();
                #[cfg(target_os = "macos")]
                let side = side.compositor_rounded_clip(
                    Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(side_width), px(panel_height)),
                    ),
                    gpui::Corners::all(px(edge::style::PANEL_RADIUS)),
                );
                root = root.child(
                    div()
                        .absolute()
                        .left(px(side_x))
                        .top(px(panel_y))
                        .w(px(side_width))
                        .h(px(panel_height))
                        .rounded(px(edge::style::PANEL_RADIUS))
                        .bg(p::card_bg())
                        .shadow(edge::style::shadows(true))
                        .overflow_hidden()
                        .child(side),
                );
            }
            if panel == Panel::Settings {
                if let Some(page) = self.edge.fly_presence.drawn {
                    let fly_x = if left {
                        panel_x + panel_width + 8.0
                    } else {
                        panel_x - 328.0
                    };
                    let fly = self.edge_settings_flyout(page, cx);
                    let on = self.edge.fly_presence.on;
                    let (opacity, scale, translate) =
                        self.edge_panel_motion("settings-fly", on, true);
                    // Fit from this frame's natural layout, before any paint.
                    // The static slot is the hit target; only its child moves.
                    root = root.child(
                        gpui::anchored()
                            .position(point(px(fly_x), px(panel_y - 40.0)))
                            .snap_to_window_with_margin(px(8.0))
                            .child(
                                div()
                                    .pixel_snap_border()
                                    .w(px(320.0))
                                    .relative()
                                    .child(self.edge_geometry("panel-slot:settings-fly".into(), on))
                                    .child(
                                        gpui::transformed(
                                            div()
                                                .pixel_snap_border()
                                                .w(px(320.0))
                                                .max_h(px(height - 16.0))
                                                .rounded(px(16.0))
                                                .bg(edge::style::surface())
                                                .shadow(edge::style::shadows(true))
                                                .opacity(opacity)
                                                .overflow_hidden()
                                                .child(self.edge_panel_measure("settings-fly", on))
                                                .child(fly),
                                        )
                                        .css_axis_coordinates()
                                        .composited()
                                        .local_shadow_coordinates()
                                        .local_paint_coordinates()
                                        .raster_shadows(edge::style::shadows(true))
                                        .origin(point(if left { 0.0 } else { 1.0 }, 0.0))
                                        .scale(size(scale, scale))
                                        .translate_precise(point(translate, 0.0)),
                                    ),
                            ),
                    );
                }
            }
            if matches!(panel, Panel::List { .. }) {
                if self.edge.customize_presence.drawn.is_some() {
                    // CSS inset-inline-end places it 8px inside the list's
                    // right edge on either dock side; the list itself stays put.
                    let customize_x = panel_x + panel_width - edge::style::CUSTOMIZE_WIDTH - 8.0;
                    let customize_height = self.edge_customize_height(
                        self.edge.customize.and_then(|menu| menu.submenu),
                        cx,
                    );
                    let customize_y =
                        (panel_y + 38.0).clamp(8.0, (height - customize_height - 8.0).max(8.0));
                    let on = self.edge.customize_presence.on;
                    let (opacity, scale, translate) =
                        self.edge_panel_motion("customize-menu", on, true);
                    let content = self.edge_customize_content(cx);
                    // The popover covers list rows; a click on it must not
                    // also reach the row under it and open that session.
                    root = root.child(
                        div()
                            .pixel_snap_border()
                            .id("edge-customize-menu")
                            .occlude()
                            .absolute()
                            .left(px(customize_x))
                            .top(px(customize_y))
                            .w(px(edge::style::CUSTOMIZE_WIDTH))
                            .child(self.edge_geometry("customize".into(), on))
                            .child(
                                gpui::transformed(
                                    div()
                                        .pixel_snap_border()
                                        .w(px(edge::style::CUSTOMIZE_WIDTH))
                                        .rounded(px(edge::style::PANEL_RADIUS))
                                        .bg(edge::style::surface())
                                        .shadow(edge::style::shadows(true))
                                        .opacity(opacity)
                                        .child(self.edge_panel_measure("customize-menu", on))
                                        .child(content),
                                )
                                .css_axis_coordinates()
                                .composited_always()
                                .raster_border_box()
                                .local_shadow_coordinates()
                                .local_paint_coordinates()
                                .raster_shadows(edge::style::shadows(true))
                                .origin(point(if left { 0.0 } else { 1.0 }, 0.0))
                                .scale(size(scale, scale))
                                .translate_precise(point(translate, 0.0)),
                            ),
                    );
                }
                if let Some(id) = self.edge.preview_presence.drawn.clone() {
                    let rail=id.parse::<TaskId>().ok().and_then(|id|self.sessions.read(cx).task_previews().get(&id)).is_some_and(|preview|matches!(&preview.state,TaskPreviewState::Ready(content) if content.turns.len()>1));
                    let (preview_width, rail_width) = edge::preview::layout(width, rail, true);
                    if preview_width >= 180.0 {
                        let px_left = if left {
                            panel_x + panel_width + 8.0
                        } else {
                            panel_x - 8.0 - preview_width
                        };
                        let row = previous_regions
                            .iter()
                            .find(|region| region.id == format!("row:{id}"))
                            .map(|region| region.rect)
                            .unwrap_or(Rect {
                                x: panel_x,
                                y: panel_y,
                                width: panel_width,
                                height: 30.0,
                            });
                        let ph = self
                            .edge
                            .panel_boxes
                            .borrow()
                            .get("list-preview")
                            .map(|rect| rect.height)
                            .unwrap_or(183.5)
                            .min(height - 16.0);
                        let py = edge::preview::top(row.y, row.y + row.height, ph, height);
                        if self.edge.preview_presence.on {
                            self.edge.preview_rect = Some(Rect {
                                x: px_left,
                                y: py,
                                width: preview_width,
                                height: ph,
                            });
                            self.edge.regions.push(HitRegion {
                                rect: Rect {
                                    x: px_left,
                                    y: py,
                                    width: preview_width,
                                    height: ph,
                                },
                                id: "preview".into(),
                            });
                            self.edge.regions.push(HitRegion {
                                rect: Rect {
                                    x: if left {
                                        px_left - 8.0
                                    } else {
                                        px_left + preview_width
                                    },
                                    y: py,
                                    width: 8.0,
                                    height: ph,
                                },
                                id: "preview".into(),
                            });
                        } else {
                            self.edge.preview_rect = None;
                        }
                        let content = self.edge_preview_content(&id, rail_width, cx);
                        let (opacity, scale, translate) = self.edge_panel_motion(
                            "list-preview",
                            self.edge.preview_presence.on,
                            true,
                        );
                        root = root.child(
                            gpui::transformed(
                                div()
                                    .pixel_snap_border()
                                    .absolute()
                                    .left(px(px_left))
                                    .top(px(py))
                                    .w(px(preview_width))
                                    .max_h(px(height - 16.0))
                                    .rounded(px(16.0))
                                    .bg(edge::style::surface())
                                    .shadow(edge::style::shadows(true))
                                    .opacity(opacity)
                                    .overflow_hidden()
                                    .child(self.edge_panel_measure(
                                        "list-preview",
                                        self.edge.preview_presence.on,
                                    ))
                                    .child(content),
                            )
                            .css_axis_coordinates()
                            .composited()
                            .local_shadow_coordinates()
                            .local_paint_coordinates()
                            .raster_shadows(edge::style::shadows(true))
                            .origin(point(if left { 0.0 } else { 1.0 }, 0.0))
                            .scale(size(scale, scale))
                            .translate_precise(point(translate, 0.0)),
                        );
                    }
                }
            }
        }
        // Match the original root stacking order: panels, toolbar, notice, talk.
        root = root.child(toolbar);
        if self.edge.drag.dragging() {
            // The release that ends a drag lands on this layer, so it never
            // reaches the dot or tab under the pointer as a click.
            root = root.child(
                div()
                    .id("edge-drag-layer")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .cursor(gpui::CursorStyle::ClosedHand),
            );
        }
        let wanted = self.edge.notices.shown.clone().filter(|_| !expanded);
        self.edge.notice_presence.update(wanted, self.edge.now());
        if let Some(notice) = self.edge.notice_presence.drawn.clone() {
            let on = self.edge.notice_presence.leaving.is_none();
            let timing = if on {
                edge::animation::Timing::new("notice-fade", edge::animation::Curve::EdgeOut)
            } else {
                edge::animation::Timing {
                    duration: edge::animation::NOTICE_EXIT_MS,
                    delay: 0.0,
                    curve: edge::animation::Curve::Linear,
                }
            };
            let notice_key = format!("finite/notice/{:?}:{}", notice.kind, notice.task);
            let scale_key = format!("{notice_key}/scale");
            let opacity = self
                .edge
                .animate(|a| a.transition(&notice_key, if on { 1.0 } else { 0.0 }, 0.0, timing));
            let scale = self.edge.animate(|a| {
                a.transition_precise(
                    &scale_key,
                    if on { 1.0 } else { 0.6 },
                    0.6,
                    if on {
                        edge::animation::Timing::new("notice-move", edge::animation::Curve::Spring)
                    } else {
                        timing
                    },
                )
            });
            let mark = previous_boxes
                .iter()
                .find(|r| r.id == format!("tile:{}", notice.task))
                .map(|r| r.rect);
            let ny = mark
                .map(|r| r.y + r.height / 2.0 - 18.0)
                .unwrap_or(y + 41.5 + capsule_height / 2.0 - 18.0)
                .clamp(8.0, height - 44.0);
            let title = self
                .edge_backend_task(&notice.task, cx)
                .map(|task| task.title.clone())
                .unwrap_or_default();
            let text = notice
                .task
                .parse()
                .ok()
                .and_then(|id| self.sessions.read(cx).task_previews().get(&id))
                .and_then(|preview| match &preview.state {
                    TaskPreviewState::Ready(content) => content.pending_question.clone(),
                    _ => None,
                })
                .unwrap_or_else(|| {
                    if notice.kind == model::AttentionKind::Question {
                        self.text(T::EdgeNoticeApproval).into()
                    } else {
                        self.text(T::EdgeNoticeFailed).into()
                    }
                });
            root = root.child(
                gpui::transformed(
                    div()
                        .pixel_snap_border()
                        .id("edge-notice")
                        .state_transition(gpui::StateTransition::none())
                        .absolute()
                        .when(left, |d| d.left(px(23.5)))
                        .when(!left, |d| d.right(px(23.5)))
                        .top(px(ny))
                        .h(px(36.0))
                        .max_w(px(320.0))
                        .px(px(14.0))
                        .rounded(px(10.0))
                        .bg(edge::style::surface())
                        .shadow(edge::style::shadows(false))
                        .opacity(opacity)
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .text_size(px(13.5))
                        .css_letter_spacing(px(-0.1))
                        .whitespace_nowrap()
                        .child(self.edge_measure("notice".into()))
                        .child(
                            div()
                                .pixel_snap_border()
                                .max_w(px(190.0))
                                .flex_none()
                                .truncate()
                                .pixel_snap_clip()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(edge::style::ink())
                                .child(title),
                        )
                        .child(
                            div()
                                .pixel_snap_border()
                                .min_w_0()
                                .truncate()
                                .pixel_snap_clip()
                                .text_color(edge::style::secondary_ink())
                                .child(text),
                        )
                        .hover(|d| d.bg(edge::style::raised()))
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            shell.edge_open_session(notice.task.clone(), cx)
                        })),
                )
                .css_axis_coordinates()
                // The authored scale property keeps its own source at scale1.
                .composited_always()
                .raster_border_box()
                .raster_shadows(edge::style::shadows(false))
                .origin(point(if left { 0.0 } else { 1.0 }, 0.5))
                .scale(size(scale, scale)),
            );
        }
        let talk_y = y + (41.5 + capsule_height + 7.5).round() + 16.5 - 24.0;
        root = root.child(self.edge_talk_chrome(width, talk_y, left));
        #[cfg(feature = "edge-parity")]
        if self
            .edge
            .parity_config
            .as_ref()
            .is_some_and(|c| c.surface == "capture")
        {
            root = div()
                .pixel_snap_border()
                .size_full()
                .relative()
                .font(p::ui_font())
                .child(self.edge_measure("capture-overlay".into()))
                .child(edge::chrome::picking_chrome(
                    self.edge_capture_help(),
                    Some(self.edge_geometry("capture-help".into(), false)),
                ));
        }
        #[cfg(feature = "edge-parity")]
        {
            let regions = self.edge.layout_regions.clone();
            let probe_config = self.edge.parity_config.clone();
            let platform = self.edge_platform();
            let mut animation_snapshot = self.edge.animate(|a| a.snapshot());
            if let Some(sample) = self.edge.visibility_snapshot() {
                animation_snapshot["transitions"]["finite/root/visibility"] = sample;
            }
            let data = serde_json::json!({
                "projects":self.sessions.read(cx).backend_projects().iter().map(|p|serde_json::json!({"id":p.id,"name":p.name,"is_general":p.is_general})).collect::<Vec<_>>(),
                "project_tabs":self.session_ui.open_project_tabs.iter().map(|p|serde_json::json!({"id":p.id,"name":p.name})).collect::<Vec<_>>(),
                "tasks":self.sessions.read(cx).backend_tasks().iter().map(|task|serde_json::json!({"id":task.id,"title":task.title,"status":task.status,"awaiting_input":task.awaiting_input,"branch":task.branch})).collect::<Vec<_>>(),
                "preview_exchanges":self.sessions.read(cx).task_previews().iter().filter_map(|(id,preview)|match &preview.state {TaskPreviewState::Ready(content)=>Some((id.to_string(),&content.exchange)),_=>None}).collect::<std::collections::BTreeMap<_,_>>(),
                "exchanges":self.sessions.read(cx).task_previews().values().filter_map(|preview|match &preview.state {TaskPreviewState::Ready(content)=>Some(&content.exchange),_=>None}).collect::<Vec<_>>(),
                "conversation":self.conversation_model.read(cx).all_entries().filter_map(|entry|entry.normalized()).map(|entry|entry.content.clone()).collect::<Vec<_>>(),
                "dictation":edge::probe::dictation_report(self.dictation.voice.as_ref()),
                "focused_composer":self.composers.values().any(|input|input.read(cx).focus_handle().is_focused(window)),
                "window_active":window.is_window_active(),
                "render_target_id":window.render_target_id(),
                "model_clock_ms":self.edge.now(),
                "flashes":self.edge.flashes,
                "flash_retention_ms":edge::animation::FLASH_MS,
                "animations":animation_snapshot,
                "ui_state":{"hidden":self.edge.hidden,"expanded":self.edge.expanded,"pointer":self.edge.pointer,"preview":self.edge.preview,"more_open":self.edge.more_open,"panel":format!("{:?}",self.edge.panel)},
            });
            root = root.child(
                gpui::canvas(
                    move |bounds, window, _| {
                        if let Some(config) = &probe_config {
                            window.set_render_frame_metadata(serde_json::json!({
                                "serial":config.serial,"clock_ms":config.clock_ms,"surface":config.surface,
                            }));
                            let mut observed = data.clone();
                            let pointer = window.mouse_position();
                            observed["native_pointer"] =
                                serde_json::json!([f32::from(pointer.x), f32::from(pointer.y)]);
                            platform.write_parity_geometry(&edge::probe::geometry_report(
                                &regions.borrow(),
                                bounds,
                                window.scale_factor(),
                                &observed,
                                config,
                            ));
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );
        }
        self.sync_edge_panel_native_views();
        self.edge.animate(|a| a.end_frame());
        crate::motion::frame::request(self.edge.frame_demand(), window, cx, true);
        // What changed for this frame may arm a timer or change what the
        // edge asks of the window system: a step follows each render.
        self.wake_edge();
        // The edge document is a compositor paint record. Preserve its static
        // paint chunks on either side of accelerated descendants, including
        // their transparent backing, before blending them into the window.
        // Drawing the tail directly into the destination changes its alpha
        // quantization compared with the original overlap-promoted record.
        p::edge_element(
            gpui::transformed(
                gpui::transformed(root.opacity(if self.edge.can_paint() { 1.0 } else { 0.0 }))
                    .record_border_box(),
            )
            .css_axis_coordinates()
            .composited_always()
            .raster_viewports(vec![gpui::Bounds::new(gpui::Point::default(), frame)]),
        )
    }

    fn edge_panel_measure(&self, slot: &'static str, on: bool) -> AnyElement {
        let boxes = self.edge.panel_boxes.clone();
        div()
            .pixel_snap_border()
            .absolute()
            .inset_0()
            .child(self.edge_geometry(
                if on {
                    if matches!(slot, "settings-fly" | "list-preview" | "customize-menu") {
                        slot.into()
                    } else {
                        "panel-frame".into()
                    }
                } else {
                    format!("retained-panel:{slot}")
                },
                false,
            ))
            .child(
                gpui::canvas(
                    move |bounds, _, _| {
                        boxes.borrow_mut().insert(
                            slot.into(),
                            Rect {
                                x: f32::from(bounds.origin.x),
                                y: f32::from(bounds.origin.y),
                                width: f32::from(bounds.size.width),
                                height: f32::from(bounds.size.height),
                            },
                        );
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }

    fn edge_panel_motion(&self, slot: &str, on: bool, quick: bool) -> (f32, f64, f64) {
        use edge::animation::{Curve, Timing};
        self.edge.animate(|store| {
            let key = format!("finite/panel/{slot}");
            let opacity = store.transition(
                &format!("{key}/opacity"),
                if on { 1.0 } else { 0.0 },
                0.0,
                Timing::new(
                    if quick {
                        "panel-quick-fade"
                    } else {
                        "panel-fade"
                    },
                    if quick { Curve::Linear } else { Curve::EdgeOut },
                ),
            );
            let timing = Timing::new(
                if quick {
                    "panel-quick-move"
                } else {
                    "panel-move"
                },
                if quick { Curve::EdgeOut } else { Curve::Spring },
            );
            let scale = store.transition_precise(
                &format!("{key}/scale"),
                if on { 1.0 } else { 0.97 },
                0.97,
                timing,
            );
            let direction = if self.edge.prefs.side == Side::Left {
                -1.0
            } else {
                1.0
            };
            let translate = store.transition_precise(
                &format!("{key}/translate"),
                if on { 0.0 } else { 6.0 * direction },
                6.0 * direction,
                timing,
            );
            (opacity, scale, translate)
        })
    }

    pub(super) fn edge_current_task(&self) -> Option<String> {
        match &self.edge.panel {
            Panel::Session(id) | Panel::Peek(id) => Some(id.clone()),
            Panel::Unread => self.edge.unread.get(self.edge.unread_cursor).cloned(),
            Panel::NewSession(_) => self
                .session_cards
                .active_card
                .and_then(|id| self.task_id_for_tab(id))
                .map(|id| id.to_string()),
            _ => None,
        }
    }

    pub(super) fn edge_measure(&self, id: String) -> AnyElement {
        self.edge_geometry(id, true)
    }
    pub(super) fn edge_geometry(&self, id: String, hit: bool) -> AnyElement {
        let regions = self.edge.measured_regions.clone();
        let boxes = self.edge.measured_boxes.clone();
        #[cfg(feature = "edge-parity")]
        let layout_regions = self.edge.layout_regions.clone();
        gpui::canvas(
            move |bounds, window, _| {
                #[cfg(feature = "edge-parity")]
                let logical_bounds = bounds;
                let bounds = window.visual_bounds(bounds);
                // Positioning uses the full layout box even when the element
                // is deliberately absent from the pointer hit regions.
                boxes.borrow_mut().push(HitRegion {
                    id: id.clone(),
                    rect: Rect {
                        x: f32::from(bounds.origin.x),
                        y: f32::from(bounds.origin.y),
                        width: f32::from(bounds.size.width),
                        height: f32::from(bounds.size.height),
                    },
                });
                #[cfg(feature = "edge-parity")]
                layout_regions
                    .borrow_mut()
                    .push(edge::probe::GeometrySample {
                        region: HitRegion {
                            id: id.clone(),
                            rect: Rect {
                                x: f32::from(bounds.origin.x),
                                y: f32::from(bounds.origin.y),
                                width: f32::from(bounds.size.width),
                                height: f32::from(bounds.size.height),
                            },
                        },
                        layout: logical_bounds,
                        transform: window.element_coordinate_mapping(),
                    });
                let mask = window.content_mask().bounds;
                let x = f32::from(bounds.origin.x).max(f32::from(mask.origin.x));
                let y = f32::from(bounds.origin.y).max(f32::from(mask.origin.y));
                let right = f32::from(bounds.right()).min(f32::from(mask.right()));
                let bottom = f32::from(bounds.bottom()).min(f32::from(mask.bottom()));
                if hit && right > x && bottom > y {
                    regions.borrow_mut().push(HitRegion {
                        rect: Rect {
                            x,
                            y,
                            width: right - x,
                            height: bottom - y,
                        },
                        id,
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    fn edge_card_button(
        &self,
        id: &'static str,
        name: &'static str,
        label: &'static str,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        cx: &Context<Self>,
    ) -> AnyElement {
        div()
            .pixel_snap_border()
            .id(id)
            .group(id)
            .size(px(32.0))
            .flex_none()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .hover(|style| style.bg(p::workspace_bg()))
            .cursor_pointer()
            .tooltip_text(cx, label, 120)
            .on_click(move |event, window, cx| {
                if event.standard_click() {
                    handler(event, window, cx);
                }
            })
            .child(
                edge::chrome::glyph(name, 16.0)
                    .text_color(p::muted())
                    .left_0()
                    .top_0()
                    .group_hover(id, |style| style.text_color(p::text())),
            )
            .into_any_element()
    }

    fn edge_panel_content(
        &mut self,
        panel: &Panel,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.edge.help
            && matches!(
                panel,
                Panel::Session(_) | Panel::Unread | Panel::NewSession(_)
            )
        {
            return div().pixel_snap_border().p(px(16.0)).child("Option twice: toggle edge\nHold Option: talk, release: send\nJ / K: next / previous unread\nEsc: close\n⌥⌘E: switch to edge").into_any_element();
        }
        match panel {
            Panel::Session(_) | Panel::Unread | Panel::NewSession(_) => {
                use super::session_cards::{SessionCardControls, SessionCardTarget};
                let target = match panel {
                    Panel::NewSession(Some(project)) => {
                        project.parse().ok().map(SessionCardTarget::NewSession)
                    }
                    // Waiting for the backend to resolve the general project.
                    Panel::NewSession(None) => None,
                    Panel::Session(id) => id.parse().ok().map(SessionCardTarget::Session),
                    Panel::Unread => self
                        .edge
                        .unread
                        .get(self.edge.unread_cursor)
                        .and_then(|id| id.parse().ok())
                        .map(SessionCardTarget::Session),
                    _ => None,
                };
                if let Some(target) = target {
                    let tab_id = self.prepare_session_card("edge", target, cx);
                    if let SessionCardTarget::Session(id) = target {
                        if self.edge.panel == *panel {
                            self.mark_card_viewed(id, cx);
                        }
                    }
                    let accessory = div()
                        .pixel_snap_border()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(self.edge_card_button(
                            "edge-card-talk",
                            "card-mic",
                            "Talk to this session",
                            cx.listener(|shell, _, _, cx| shell.edge_begin_talk(None, cx)),
                            cx,
                        ))
                        .child(self.edge_card_button(
                            "edge-card-capture",
                            "card-camera",
                            "Capture for this session",
                            cx.listener(|shell, _, window, cx| {
                                shell.edge_capture(None, window, cx)
                            }),
                            cx,
                        ))
                        .child(self.edge_card_button(
                            "edge-panel-main",
                            "card-external-link",
                            self.text(T::SessionOpenButton),
                            cx.listener(|shell, _, _, cx| {
                                if let Some(id) = shell.edge_current_task() {
                                    shell.edge_open_main(&id, cx);
                                }
                            }),
                            cx,
                        ))
                        .into_any_element();
                    return self.render_session_card(
                        tab_id,
                        SessionCardControls {
                            pager: matches!(panel, Panel::Unread).then(|| {
                                crate::inbox::InboxPager {
                                    order: self
                                        .edge
                                        .unread
                                        .iter()
                                        .filter_map(|id| id.parse().ok())
                                        .collect(),
                                    cursor: self.edge_current_task().and_then(|id| id.parse().ok()),
                                    index: self.edge.unread_cursor,
                                    shown: Default::default(),
                                }
                            }),
                            on_close: Rc::new(|shell, _, cx| shell.close_edge_panel(cx)),
                            on_step: Some(Rc::new(|shell, delta, cx| {
                                shell.edge_step_unread(delta, cx)
                            })),
                            on_open_changes: Rc::new(|shell, _, run, _, cx| {
                                shell.open_edge_changes(run, cx)
                            }),
                            accessory: Some(accessory),
                            enter: false,
                            toggle_shortcut: "Option twice".into(),
                        },
                        cx,
                    );
                }
                div()
                    .pixel_snap_border()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(crate::icons::spinner(20.0, p::muted()))
                    .into_any_element()
            }
            Panel::Peek(id) => self.edge_preview_content(id, None, cx),
            /* The preview uses the same Markdown and exchange API as the
             * main session preview; it never marks the session read. */
            Panel::Closed => div().pixel_snap_border().into_any_element(),
            Panel::List { .. } => self.edge_list_content(cx),
            Panel::Settings => self.edge_settings_content(cx),
        }
    }

    fn edge_preview_content(
        &self,
        id: &str,
        rail_width: Option<f32>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let task = id.parse::<TaskId>().ok();
        let content = task
            .and_then(|task| self.sessions.read(cx).task_previews().get(&task))
            .and_then(|preview| match &preview.state {
                TaskPreviewState::Ready(content) => Some(content.clone()),
                _ => None,
            });
        let Some(content) = content else {
            return div()
                .pixel_snap_border()
                .p(px(14.0))
                .child(self.text(T::SessionPreviewLoading))
                .into_any_element();
        };
        let selected = self.edge.preview_turn.and_then(|turn| {
            task.and_then(|task| {
                self.sessions
                    .read(cx)
                    .task_session_previews()
                    .get(&(task, turn))
                    .cloned()
            })
        });
        let exchange = match &selected {
            Some(TaskSessionPreviewState::Ready(exchange)) => exchange,
            _ => &content.exchange,
        };
        // The prompt stays put; only the reply scrolls, under a fade pinned to
        // the bottom of its viewport. Every column child keeps its own height
        // so nothing above the reply is squeezed when the card is full.
        let mut body = div()
            .pixel_snap_border()
            .text_color(edge::style::ink())
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .mt(px(8.0))
            .when(rail_width.is_some(), |body| body.pl(px(10.0)))
            .flex()
            .flex_col()
            .gap(px(8.0));
        if let (Some(task), Some(user)) = (task, &exchange.user) {
            body = body.child(
                div()
                    .pixel_snap_border()
                    .flex_none()
                    .child(self.preview_user_message(task, user, cx)),
            );
        }
        if self.edge.preview_turn.is_none() {
            if let Some(question) = &content.pending_question {
                body = body.child(
                    div()
                        .pixel_snap_border()
                        .flex_none()
                        .text_color(p::blue())
                        .child(question.clone()),
                );
            }
        }
        if let Some(assistant) = &exchange.assistant {
            let reply = match task {
                Some(task) => self.markdown_body_for_task(
                    TabId(uuid::Uuid::from_u128(0x6564676570726576)),
                    task,
                    assistant,
                    cx,
                ),
                None => self.markdown_body(
                    TabId(uuid::Uuid::from_u128(0x6564676570726576)),
                    assistant,
                    cx,
                ),
            };
            body = body.child(
                div()
                    .pixel_snap_border()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .pixel_snap_border()
                            .id("edge-preview-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px(px(4.0))
                            .pb(px(16.0))
                            .child(
                                gpui::transformed(div().pixel_snap_border().w_full().child(reply))
                                    .css_axis_coordinates()
                                    .composited_always()
                                    .raster_border_box(),
                            ),
                    )
                    .child(
                        gpui::transformed(
                            div()
                                .pixel_snap_border()
                                .absolute()
                                .left(px(4.0))
                                .right(px(4.0))
                                .bottom_0()
                                .h(px(40.0))
                                .bg(gpui::linear_gradient(
                                    180.0,
                                    gpui::linear_color_stop(
                                        edge::style::with_alpha(edge::style::surface(), 0.0),
                                        0.0,
                                    ),
                                    gpui::linear_color_stop(edge::style::surface(), 1.0),
                                )),
                        )
                        .css_axis_coordinates()
                        .composited_always()
                        .raster_border_box(),
                    ),
            );
        }
        if matches!(selected, Some(TaskSessionPreviewState::Loading)) {
            body = body.child(
                div()
                    .pixel_snap_border()
                    .flex_none()
                    .child(self.text(T::SessionPreviewLoading)),
            );
        }
        // The header and footer are fixed; this row takes what is left of the
        // card's height and clips to it, with the rail and reply scrolling.
        let mut root = div().pixel_snap_border().w_full().flex_1().min_h_0().flex();
        if let Some(width) = rail_width {
            let mut rail = div()
                .pixel_snap_border()
                .id("edge-turn-rail")
                .w(px(width))
                .flex_none()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(6.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .border_r_1()
                .border_color(p::card_border());
            for turn in content.turns {
                let session = turn.session_id;
                rail = rail.child(
                    div()
                        .pixel_snap_border()
                        .id(SharedString::from(format!("edge-turn-{session}")))
                        .relative()
                        .flex_none()
                        .px(px(7.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .text_size(px(10.0))
                        .line_height(px(14.0))
                        .hover(|style| style.bg(p::hover()))
                        .cursor_pointer()
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            shell.edge.preview_turn = Some(session);
                            if let Some(task) = task {
                                shell.api.request_task_session_preview(task, session);
                            }
                            cx.notify();
                        }))
                        .child(self.edge_measure(format!("turn:{session}")))
                        .child(div().pixel_snap_border().line_clamp(3).child(turn.user)),
                );
            }
            root = root.child(rail);
        }
        let detail = root.child(body);
        let task_record = task.and_then(|id| self.sessions.read(cx).backend_task(id));
        let project = task_record
            .and_then(|task| {
                self.sessions
                    .read(cx)
                    .backend_projects()
                    .iter()
                    .find(|project| project.id == task.project_id)
            })
            .map(|project| project.name.clone())
            .unwrap_or_default();
        let (status, asks) = self
            .edge_dots(cx)
            .iter()
            .find(|dot| dot.id == id)
            .map_or((Status::Idle, false), |dot| {
                (dot.status, dot.awaiting_input)
            });
        let status_label = self.text(match status {
            Status::Waiting => {
                if asks {
                    T::InboxStatusWaiting
                } else {
                    T::InboxStatusFailed
                }
            }
            Status::Running => T::InboxStatusRunning,
            Status::Done => T::InboxStatusFinished,
            Status::Idle => T::EdgeToolbarStatusIdle,
        });
        let agent = task_record.and_then(|task| task.last_executor.as_deref());
        let agent_label = match agent {
            Some("CODEX") => self.text(T::McpExecutorOptionCodex),
            Some("CLAUDE_CODE") => self.text(T::McpExecutorOptionClaude),
            Some("PI") => self.text(T::McpExecutorOptionPi),
            Some("ANTIGRAVITY") => "Antigravity",
            Some("HERMES") => "Hermes",
            _ => "",
        };
        let sub = [agent_label, project.as_str(), status_label]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let title = task_record
            .map(|task| task.title.clone())
            .unwrap_or_default();
        let mut frame = div()
            .pixel_snap_border()
            .w_full()
            .max_h(px(460.0))
            .flex()
            .flex_col()
            .child(
                div()
                    .pixel_snap_border()
                    .pl(px(14.0))
                    .pr(px(12.0))
                    .pt(px(11.0))
                    .pb(px(1.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .child(
                        div()
                            .pixel_snap_border()
                            .size(px(16.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .children(crate::icons::agent_logo_at_device_scale(
                                agent,
                                14.0,
                                edge::style::secondary_ink(),
                            )),
                    )
                    .child(
                        div()
                            .pixel_snap_border()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .pixel_snap_border()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .pixel_snap_border()
                                    .mt(px(2.0))
                                    .text_size(px(11.0))
                                    .text_color(edge::style::secondary_ink())
                                    .truncate()
                                    .child(sub),
                            ),
                    ),
            )
            .child(
                div()
                    .pixel_snap_border()
                    .pl(px(14.0))
                    .pr(px(12.0))
                    .pb(px(10.0))
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .text_size(px(12.5))
                    .line_height(px(20.0))
                    .child(detail),
            );
        if status == Status::Running || (asks && content.pending_question.is_none()) {
            let mut status_row = div()
                .pixel_snap_border()
                .px(px(14.0))
                .pb(px(8.0))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(12.0))
                .line_height(relative(1.5))
                .text_color(edge::style::secondary_ink());
            if status == Status::Running {
                // The spinner turns on retained paint frames; sampling its
                // phase does not keep the edge view rendering.
                let period = edge::animation::ms("spin");
                let phase = self.edge.animate(|a| {
                    a.offscreen_cycle_with_delay(
                        &format!("cycle/preview/{id}/spin"),
                        "running",
                        "spin",
                        0.0,
                    )
                });
                status_row = status_row.child(crate::motion::ambient::spin(
                    gpui::transformed(edge::chrome::preview_spinner())
                        .css_axis_coordinates()
                        .composited_always(),
                    self.edge.paint_timeline(phase * period),
                    period,
                    0.0,
                ));
            }
            frame = frame.child(status_row.child(status_label));
        }
        let mut foot = div()
            .pixel_snap_border()
            .px(px(14.0))
            .pb(px(9.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(px(11.0))
            .line_height(relative(1.5))
            .text_color(edge::style::secondary_ink())
            .child(
                div()
                    .pixel_snap_border()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        gpui::svg()
                            .path("icons/folder.svg")
                            .size(px(11.0))
                            .flex_none()
                            .text_color(edge::style::secondary_ink())
                            .pixel_snap()
                            .raster_at_device_scale(),
                    )
                    .child(project),
            );
        if let Some(branch) = task_record.and_then(|task| task.branch.as_ref()) {
            foot = foot
                .child(
                    div()
                        .pixel_snap_border()
                        .w(px(1.0))
                        .h(px(10.0))
                        .bg(edge::style::hairline()),
                )
                .child(
                    div()
                        .pixel_snap_border()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            gpui::svg()
                                .path("icons/git-branch.svg")
                                .size(px(11.0))
                                .flex_none()
                                .text_color(edge::style::secondary_ink())
                                .pixel_snap()
                                .raster_at_device_scale(),
                        )
                        .child(branch.clone()),
                );
        }
        frame.child(foot).into_any_element()
    }

    /// The edge list's sections: the left panel's session list, with the
    /// same filters, order, grouping and folding, laid out as sections.
    fn edge_list_sections(&self, cx: &App) -> Vec<model::ListSection> {
        use super::sidebar::{SessionList, SessionListBody};
        use crate::session_preferences::SidebarSection;
        let section = |key: String,
                       label: String,
                       header: model::ListHeader,
                       project: Option<String>,
                       rows: Vec<crate::session_rows::SessionListRow>,
                       folds: bool| {
            let ids = rows
                .iter()
                .map(|row| row.task.id.to_string())
                .collect::<Vec<_>>();
            let nesting = rows
                .iter()
                .map(|row| (row.task.id.to_string(), row.nesting))
                .collect();
            let preview = if folds {
                self.session_list_preview(&rows, cx)
                    .visible
                    .iter()
                    .map(|row| row.task.id.to_string())
                    .collect()
            } else {
                ids.clone()
            };
            model::ListSection {
                key,
                label,
                header,
                project,
                ids,
                preview,
                nesting,
            }
        };
        let SessionList { pinned, body } = self.session_list(cx);
        let mut sections = Vec::new();
        if !pinned.is_empty() {
            sections.push(section(
                "pinned".into(),
                self.sidebar_section_label_text(SidebarSection::Pinned)
                    .into(),
                model::ListHeader::Caption,
                None,
                self.session_list_rows(&pinned, true, cx),
                false,
            ));
        }
        match body {
            SessionListBody::Projects { projects, chats } => {
                for group in projects.into_iter().filter(|group| !group.tasks.is_empty()) {
                    sections.push(section(
                        format!("project:{}", group.id),
                        group.name,
                        model::ListHeader::Project {
                            badge_color: group.badge_color,
                        },
                        Some(group.id.to_string()),
                        self.session_list_rows(&group.tasks, false, cx),
                        true,
                    ));
                }
                if !chats.is_empty() {
                    sections.push(section(
                        "chats".into(),
                        self.sidebar_section_label_text(SidebarSection::Chats)
                            .into(),
                        model::ListHeader::Caption,
                        None,
                        self.session_list_rows(&chats, false, cx),
                        true,
                    ));
                }
            }
            SessionListBody::Groups(groups) => {
                for group in groups.into_iter().filter(|group| !group.tasks.is_empty()) {
                    // Ungrouped, the one group is the whole list.
                    let label = if group.name.is_empty() {
                        self.sidebar_section_label_text(SidebarSection::Sessions)
                            .into()
                    } else {
                        group.name
                    };
                    sections.push(section(
                        group.key,
                        label,
                        model::ListHeader::Caption,
                        None,
                        self.session_list_rows(&group.tasks, false, cx),
                        true,
                    ));
                }
            }
        }
        sections
    }

    fn edge_list_content(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.edge.held_list.is_none() {
            self.edge.held_list = Some(self.edge_list_sections(cx));
        }
        let groups = self.edge.held_list.clone().unwrap_or_default();
        // The customize button stays centered on the first heading.
        let first_heading = groups
            .first()
            .map_or(edge::style::LIST_CAPTION_HEIGHT, |group| {
                group.header.height()
            });
        let customizing = self.edge.customize.is_some();
        let filtering = crate::sidebar_view::read_filters(&self.draft_ui_state).is_active();
        let show = crate::sidebar_view::read_show(&self.draft_ui_state);
        let mut list = div()
            .pixel_snap_border()
            .id("edge-session-list")
            .h_full()
            .max_h(px(edge::style::LIST_MAX_HEIGHT))
            .overflow_y_scroll()
            .px(px(6.0))
            .pt(px(edge::style::LIST_PAD_TOP))
            .pb(px(edge::style::LIST_PAD_BOTTOM))
            .flex()
            .flex_col()
            .gap(px(edge::style::LIST_ROW_GAP))
            .relative()
            // The customize button sits over the first heading's right end, as
            // on the left panel's list heading. It paints above the rows.
            .child_with_paint_priority(
                div()
                    .pixel_snap_border()
                    .id("edge-customize")
                    .state_transition(gpui::StateTransition::none())
                    .group("edge-customize")
                    .absolute()
                    .top(px(
                        10.0 + (first_heading - edge::style::LIST_CAPTION_HEIGHT) / 2.0
                    ))
                    .right(px(11.0))
                    .size(px(edge::style::CUSTOMIZE_BUTTON_SIZE))
                    .rounded(px(7.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(customizing, |d| d.bg(edge::style::raised()))
                    .hover(|d| d.bg(edge::style::raised()))
                    .child(self.edge_geometry("customize".into(), true))
                    .child(
                        icon(
                            "list-filter",
                            15.0,
                            if filtering {
                                p::blue()
                            } else if customizing {
                                edge::style::ink()
                            } else {
                                edge::style::secondary_ink()
                            },
                        )
                        .when(!filtering, |glyph| {
                            glyph
                                .group_hover("edge-customize", |d| d.text_color(edge::style::ink()))
                        }),
                    )
                    .on_click(cx.listener(|shell, _, _, cx| {
                        shell.edge.customize = match shell.edge.customize {
                            Some(_) => None,
                            None => Some(model::Customize::default()),
                        };
                        shell.edge.pointer = None;
                        cx.notify();
                    })),
                1,
            );
        if groups.is_empty() {
            list = list.child(
                div()
                    .pixel_snap_border()
                    .h(px(22.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(9.0))
                    .pr(px(38.0))
                    .text_size(px(12.0))
                    .text_color(edge::style::quiet_ink())
                    .child(self.text(if filtering {
                        T::SidebarNoMatches
                    } else {
                        T::NoChats
                    })),
            );
        }
        let dots = self.edge_dots(cx);
        let sections = groups
            .into_iter()
            .map(|group| {
                let unfolded = self.edge.unfolded.contains(&group.key);
                let tasks = group
                    .ids
                    .iter()
                    .filter(|id| unfolded || group.preview.contains(id))
                    .filter_map(|id| {
                        self.edge_backend_task(id, cx)
                            .filter(|task| {
                                !matches!(task.status, TaskStatus::Cancelled)
                                    && task.archived_at.is_none()
                            })
                            .cloned()
                    })
                    .collect::<Vec<_>>();
                (group, unfolded, tasks)
            })
            .collect::<Vec<_>>();
        // Delegation lines and relation marks, as on the left panel.
        self.sync_relation_refs(cx);
        let relations = self.shown_relations(self.edge_hovered_task(), cx);
        let selected = relations.as_ref().map(|relations| relations.session);
        let running = crate::session_relations::running_delegation_counts(
            self.sessions.read(cx).backend_tasks(),
            |task| self.session_activity(task, cx),
        );
        self.edge
            .list_trees
            .resize_with(sections.len(), Default::default);
        let mut row_index = 0;
        for (group_index, (group, unfolded, tasks)) in sections.into_iter().enumerate() {
            let project = group.project.clone();
            let heading = match &group.header {
                // A project heading is its folder and name, as on the left
                // panel; the folder takes the project's badge color.
                model::ListHeader::Project { badge_color } => div()
                    .pixel_snap_border()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(icon(
                        "folder-open",
                        15.0,
                        badge_color
                            .as_deref()
                            .and_then(super::render::project_badge_color)
                            .unwrap_or_else(edge::style::tool_ink),
                    ))
                    .child(
                        div()
                            .pixel_snap_border()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.0))
                            .text_color(edge::style::ink())
                            .child(group.label.clone()),
                    ),
                model::ListHeader::Caption => div()
                    .pixel_snap_border()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.0))
                    .text_color(edge::style::quiet_ink())
                    .child(group.label.clone()),
            };
            let heading_top = if group_index > 0 {
                edge::style::css_px(edge::style::LIST_SECTION_GAP, self.edge.display_scale)
            } else {
                0.0
            };
            list = list.child(
                div()
                    .pixel_snap_border()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(group.header.height()))
                    .flex_none()
                    .mt(px(heading_top))
                    .px(px(9.0))
                    .when(group_index == 0, |d| d.pr(px(38.0)))
                    .child(heading)
                    .when(group.key != "pinned", |header| {
                        header.child(
                            div()
                                .pixel_snap_border()
                                .id(SharedString::from(format!("edge-group-new-{}", group.key)))
                                .group("edge-list-new")
                                .size(px(edge::style::LIST_NEW_SIZE))
                                .flex_none()
                                .mr(px(4.0))
                                .rounded(px(6.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(|d| {
                                    d.bg(edge::style::raised()).text_color(edge::style::ink())
                                })
                                .child(
                                    edge::chrome::glyph("list-plus", 14.0)
                                        .text_color(edge::style::quiet_ink())
                                        .group_hover("edge-list-new", |d| {
                                            d.text_color(edge::style::ink())
                                        }),
                                )
                                .on_click(cx.listener(move |shell, _, _, cx| {
                                    shell.edge_new_session(project.clone(), cx)
                                })),
                        )
                    }),
            );
            // The list holds its rows while it is open, but one that is
            // archived meanwhile leaves it, and a session can change hands.
            let tree = &mut self.edge.list_trees[group_index];
            DelegationTree::sync(
                tree,
                tasks.iter().map(|task| {
                    Some(TreeRow {
                        session: task.id,
                        delegator: task.delegated_from_id,
                        depth: group
                            .nesting
                            .get(&task.id.to_string())
                            .map_or(0, |nesting| nesting.depth),
                    })
                }),
            );
            let tree = tree.clone();
            let first_row_offset = group.header.first_row_offset();
            for (in_group, task) in tasks.into_iter().enumerate() {
                let id = task.id.to_string();
                let nesting = group.nesting.get(&id).copied().unwrap_or_default();
                let row_top = if in_group == 0 { first_row_offset } else { 0.0 };
                let status = dots
                    .iter()
                    .find(|d| d.id == id)
                    .map(|d| d.status)
                    .unwrap_or(Status::Idle);
                let previewed = self.edge.preview.as_ref() == Some(&id);
                let voice_id = id.clone();
                let flashing = self.edge.flashes.contains_key(&id);
                let hovered =
                    previewed || self.edge.pointer.as_deref() == Some(&format!("row:{id}"));
                let row_color = if flashing {
                    edge::style::mix(edge::style::raised(), edge::style::done(), 0.12)
                } else {
                    edge::style::with_alpha(edge::style::raised(), if hovered { 1.0 } else { 0.0 })
                };
                let mut timing = edge::animation::Timing::new(
                    if hovered { "row-hover" } else { "row-fade" },
                    edge::animation::Curve::EdgeOut,
                );
                if flashing {
                    timing.duration = edge::animation::FLASH_ROW_ENTER_MS;
                }
                let row_color = self.edge.animate(|a| {
                    edge::animation::color(
                        a,
                        &format!("finite/row/{id}/background"),
                        row_color,
                        timing,
                    )
                });
                let unread = self.sidebar_task_unread(&task, cx);
                let host = show
                    .environment
                    .then(|| self.session_host_name(task.id))
                    .flatten();
                let branch = show.branch.then(|| task.branch.clone()).flatten();
                // The row's end, as on the left panel: a live session's status,
                // otherwise the pull request, next run or time. Hovered, it
                // offers to talk to the session instead.
                let live = self.session_activity(&task, cx).is_busy() || flashing;
                let trailing = if hovered {
                    div()
                        .pixel_snap_border()
                        .id(SharedString::from(format!("edge-row-mic-{id}")))
                        .group("edge-list-mic")
                        .size(px(edge::style::LIST_MIC_SIZE))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            shell.edge_begin_talk(Some(Target::Session(voice_id.clone())), cx)
                        }))
                        .child(
                            edge::chrome::glyph("list-mic", 15.0)
                                .text_color(edge::style::quiet_ink())
                                .group_hover("edge-list-mic", |d| d.text_color(edge::style::ink())),
                        )
                        .into_any_element()
                } else if live {
                    edge::chrome::status_dot(status, row_index, &self.edge, &id)
                } else {
                    self.session_row_detail(&task, row_index, cx)
                };
                let open_id = id.clone();
                let row = div()
                    .pixel_snap_border()
                    .id(SharedString::from(format!("edge-row-{id}")))
                    .state_transition(gpui::StateTransition::none())
                    .relative()
                    .h(px(edge::style::LIST_ROW_HEIGHT))
                    .flex_none()
                    .mt(px(row_top))
                    .pl(px(edge::style::list_lead_x(nesting.depth)))
                    .pr(px(10.0))
                    .rounded(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(edge::style::LIST_ROW_LEAD_GAP))
                    .text_size(px(13.0))
                    .text_color(edge::style::ink())
                    .bg(row_color)
                    .cursor_default()
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        shell.edge_open_session(open_id.clone(), cx)
                    }))
                    .child(self.edge_measure(format!("row:{id}")))
                    .child(
                        div()
                            .pixel_snap_border()
                            .w(px(edge::style::LIST_ROW_LEAD))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(self.session_leading_marker(&task, cx)),
                    )
                    .child(
                        div()
                            .pixel_snap_border()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .pixel_snap_border()
                                    .min_w_0()
                                    .truncate()
                                    .when(unread, |title| title.font_weight(FontWeight::SEMIBOLD))
                                    .when(task.title.is_empty(), |title| {
                                        title.text_color(edge::style::quiet_ink())
                                    })
                                    .child(if task.title.is_empty() {
                                        self.text(T::SessionUnresolved).to_string()
                                    } else {
                                        task.title.clone()
                                    }),
                            )
                            .when_some(host, |line, host| {
                                line.child(super::render::sidebar_row_meta("server", host))
                            })
                            .when_some(branch, |line, branch| {
                                line.child(super::render::sidebar_row_meta("git-branch", branch))
                            }),
                    )
                    .children(self.session_delegation_controls(
                        task.id,
                        nesting,
                        running.get(&task.id).copied().unwrap_or(0),
                        row_index,
                        cx,
                    ))
                    .child(
                        div()
                            .pixel_snap_border()
                            .flex_none()
                            .min_w(px(edge::style::LIST_MIC_SIZE))
                            .flex()
                            .items_center()
                            .justify_end()
                            .child(trailing),
                    )
                    .children(edge_delegation_lines(&tree, in_group, selected, row_top))
                    .children(
                        super::sidebar::relation_mark(
                            relations.as_ref().and_then(|relations| {
                                relations.counterparts.get(&task.id).copied()
                            }),
                        )
                        .map(|mark| mark.left(px(edge::style::LIST_RELATION_MARK_X))),
                    );
                list =
                    list.child_with_paint_priority(gpui::transformed(row).record_border_box(), 1);
                row_index += 1;
            }
            let hidden = group.ids.len().saturating_sub(group.preview.len());
            if hidden > 0 {
                let key = group.key.clone();
                list = list.child(
                    div()
                        .pixel_snap_border()
                        .relative()
                        .id(SharedString::from(format!("edge-unfold-{key}")))
                        .group(SharedString::from(format!("edge-unfold-{key}")))
                        .h(px(edge::style::LIST_FOLD_HEIGHT))
                        .flex_none()
                        .pl(px(edge::style::LIST_ROW_PAD_X))
                        .pr(px(13.0))
                        .rounded(px(8.0))
                        .flex()
                        .items_center()
                        .gap(px(edge::style::LIST_ROW_LEAD_GAP))
                        .text_size(px(13.0))
                        .text_color(edge::style::quiet_ink())
                        .hover(|d| d.bg(edge::style::raised()).text_color(edge::style::ink()))
                        .cursor_pointer()
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            if !shell.edge.unfolded.remove(&key) {
                                shell.edge.unfolded.insert(key.clone());
                            }
                            cx.notify();
                        }))
                        .child(
                            div()
                                .pixel_snap_border()
                                .w(px(edge::style::LIST_ROW_LEAD))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon(
                                    if unfolded {
                                        "chevron-up"
                                    } else {
                                        "edge/ellipsis"
                                    },
                                    14.0,
                                    edge::style::quiet_ink(),
                                )),
                        )
                        .child(if unfolded {
                            self.text(T::ShowFewerSessions).to_owned()
                        } else {
                            self.text_with(T::ShowMoreSessions, &[("count", &hidden.to_string())])
                        }),
                );
            }
        }
        list.into_any_element()
    }
}

/// The delegation lines crossing an edge-list row. The row sits `top` below
/// the previous item's gap; the slices span from there to the next item's top
/// edge, so neighboring slices meet.
fn edge_delegation_lines(
    tree: &std::rc::Rc<DelegationTree>,
    index: usize,
    selected: Option<TaskId>,
    top: f32,
) -> Option<gpui::Canvas<()>> {
    let lines = super::sidebar::delegation_lines(
        tree,
        index,
        selected,
        edge::style::LIST_ROW_LEAD,
        edge::style::list_lead_x,
        move |_| top + edge::style::LIST_ROW_HEIGHT / 2.0,
    )?;
    Some(
        lines
            .absolute()
            .left_0()
            .right_0()
            .top(px(-top))
            .bottom(px(-edge::style::LIST_ROW_GAP)),
    )
}

#[cfg(test)]
mod list_tests {
    use std::rc::Rc;

    use super::super::test_host::{open_edge_window, open_fixture_project, open_window};
    use super::*;

    #[test]
    fn pending_approval_expands_until_collapsed() {
        assert_eq!(session_panel_height_for(900.0, true), 760.0);
        assert_eq!(session_panel_height_for(900.0, false), 640.0);
        assert_eq!(session_panel_height_for(720.0, true), 672.0);
        assert_eq!(session_panel_height_for(120.0, true), 100.0);
    }

    fn session(
        project: backend_protocol::ProjectId,
        id: u128,
        title: &str,
        minutes_ago: i64,
        status: TaskStatus,
    ) -> backend_protocol::Task {
        let mut task = optimistic_new_task_row(
            TabId(Uuid::from_u128(id)),
            project,
            title.into(),
            chrono::Utc::now() - chrono::Duration::minutes(minutes_ago),
        );
        task.status = status;
        task
    }

    fn listed(
        shell: &Entity<ChroShell>,
        cx: &mut gpui::VisualTestContext,
    ) -> Vec<(String, Vec<String>)> {
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            shell
                .edge_list_sections(cx)
                .into_iter()
                .map(|section| {
                    let titles = section
                        .ids
                        .iter()
                        .map(|id| {
                            shell
                                .edge_backend_task(id, cx)
                                .map(|task| task.title.clone())
                                .unwrap_or_default()
                        })
                        .collect();
                    (section.label, titles)
                })
                .collect()
        })
    }

    /// The edge list is the left panel's list: what the customize menu's
    /// filters keep, in its chat order, under the same project heading.
    #[gpui::test]
    fn edge_list_follows_the_left_panel_filters_and_order(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        let project = open_fixture_project(&shell, cx);
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.sessions.update(cx, |sessions, cx| {
                    sessions.list_tasks(
                        vec![
                            session(project, 11, "finished", 1, TaskStatus::Completed),
                            session(project, 12, "working", 5, TaskStatus::InProgress),
                            session(project, 13, "older", 9, TaskStatus::Completed),
                        ],
                        cx,
                    )
                });
            })
        });
        assert_eq!(
            listed(&shell, cx),
            vec![(
                "Fixture".to_owned(),
                vec!["finished".into(), "working".into(), "older".into()]
            )]
        );

        // Status order puts the running session first.
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.edge_customize_choose(
                    sidebar_customize::CustomizeAction::ChatOrder(
                        crate::sidebar_view::ChatOrder::Status,
                    ),
                    cx,
                )
            })
        });
        assert_eq!(
            listed(&shell, cx)[0].1,
            vec!["working".to_owned(), "finished".into(), "older".into()]
        );

        // A Running filter leaves only that session, and the edge list
        // rebuilds without waiting for the panel to close.
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.edge.held_list = Some(Vec::new());
                shell.edge_customize_choose(
                    sidebar_customize::CustomizeAction::Status(
                        crate::sidebar_view::StatusFilter::Running,
                    ),
                    cx,
                );
                assert!(shell.edge.held_list.is_none());
            })
        });
        assert_eq!(
            listed(&shell, cx),
            vec![("Fixture".to_owned(), vec!["working".to_owned()])]
        );
    }

    /// Delegated sessions nest in the edge list as on the left panel, and
    /// folding a delegating session there folds it in both.
    #[gpui::test]
    fn edge_list_nests_delegated_sessions_like_the_left_panel(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        let project = open_fixture_project(&shell, cx);
        let delegator = session(project, 21, "delegator", 3, TaskStatus::Completed);
        let mut delegated = session(project, 22, "delegated", 2, TaskStatus::Completed);
        delegated.delegated_from_id = Some(delegator.id);
        let mut nested = session(project, 23, "nested", 1, TaskStatus::Completed);
        nested.delegated_from_id = Some(delegated.id);
        let (delegator_id, delegated_id, nested_id) = (delegator.id, delegated.id, nested.id);
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.draft_ui_state.insert(
                    crate::session_preferences::NEST_DELEGATIONS_STORAGE_KEY.into(),
                    true.into(),
                );
                shell.sessions.update(cx, |sessions, cx| {
                    sessions.list_tasks(vec![delegator, delegated, nested], cx)
                });
            })
        });
        let nesting = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let section = shell.read(cx).edge_list_sections(cx).remove(0);
                section
                    .ids
                    .iter()
                    .map(|id| {
                        let n = section.nesting[id];
                        (id.clone(), n.depth, n.descendant_count, n.expanded)
                    })
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(
            nesting(cx),
            vec![
                (delegator_id.to_string(), 0, 2, true),
                (delegated_id.to_string(), 1, 1, true),
                (nested_id.to_string(), 2, 0, false),
            ]
        );

        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.edge.held_list = Some(Vec::new());
                shell.toggle_delegation_nesting(delegator_id, cx);
                assert!(shell.edge.held_list.is_none());
            })
        });
        assert_eq!(nesting(cx), vec![(delegator_id.to_string(), 0, 2, false)]);
    }

    /// Both session lists follow the hovered session while it relates to
    /// another one, otherwise the session open in the window.
    #[gpui::test]
    fn the_lists_follow_the_hovered_session_that_has_relations(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        let project = open_fixture_project(&shell, cx);
        let open = session(project, 31, "open", 1, TaskStatus::Completed);
        let mut open_child = session(project, 32, "open child", 2, TaskStatus::Completed);
        open_child.delegated_from_id = Some(open.id);
        let hovered = session(project, 33, "hovered", 3, TaskStatus::Completed);
        let mut hovered_child = session(project, 34, "hovered child", 4, TaskStatus::Completed);
        hovered_child.delegated_from_id = Some(hovered.id);
        let alone = session(project, 35, "alone", 5, TaskStatus::Completed);
        let (open_id, hovered_id, alone_id) = (open.id, hovered.id, alone.id);
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.sessions.update(cx, |sessions, cx| {
                    sessions.list_tasks(vec![open, open_child, hovered, hovered_child, alone], cx)
                });
                let followed = |shell: &ChroShell, hovered, cx: &App| {
                    shell
                        .shown_relations(hovered, cx)
                        .map(|relations| relations.session)
                };
                assert_eq!(followed(shell, Some(alone_id), cx), None);
                shell.session_ui.active_task = Some(open_id);
                assert_eq!(followed(shell, None, cx), Some(open_id));
                assert_eq!(followed(shell, Some(hovered_id), cx), Some(hovered_id));
                assert_eq!(followed(shell, Some(alone_id), cx), Some(open_id));
            })
        });
    }

    /// The open list keeps its rows' places. A delegator archived meanwhile
    /// leaves it, and the session it delegated is not joined to the row that
    /// is now above.
    #[gpui::test]
    fn a_delegator_archived_under_the_open_list_takes_its_line_along(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::relation_connector::RailShape;

        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_edge_window(clock, cx);
        let cx = &mut window_cx;
        let project = open_fixture_project(&shell, cx);
        let above = session(project, 41, "A", 1, TaskStatus::Completed);
        let mut delegator = session(project, 42, "B", 2, TaskStatus::Completed);
        let mut delegated = session(project, 43, "C", 3, TaskStatus::Completed);
        delegated.delegated_from_id = Some(delegator.id);
        let list = |tasks: Vec<backend_protocol::Task>, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                shell.update(cx, |shell, cx| {
                    shell
                        .sessions
                        .update(cx, |sessions, cx| sessions.list_tasks(tasks, cx));
                    cx.notify();
                })
            });
            cx.run_until_parked();
        };
        let shapes = |rows: usize, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let tree = shell.read(cx).edge.list_trees[0].clone();
                (0..rows)
                    .map(|index| {
                        tree.slices(index, None, usize::MAX)
                            .into_iter()
                            .map(|slice| slice.shape)
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>()
            })
        };
        list(
            vec![above.clone(), delegator.clone(), delegated.clone()],
            cx,
        );
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.edge.held_list = None;
                shell.edge.open_panel(Panel::List { held: true });
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert_eq!(
            shapes(3, cx),
            [vec![], vec![RailShape::Start], vec![RailShape::End]]
        );

        delegator.archived_at = Some(chrono::Utc::now());
        list(vec![above, delegator, delegated.clone()], cx);
        cx.update(|_, cx| {
            let held = shell.read(cx).edge.held_list.as_ref().expect("still open");
            assert_eq!(held[0].nesting[&delegated.id.to_string()].depth, 1);
        });
        assert_eq!(shapes(3, cx), [vec![], vec![], vec![]]);
    }

    /// The customize popover floats over the list's rows: a click on one of
    /// its items reaches the item, not the row painted under it.
    #[gpui::test]
    fn edge_customize_items_take_clicks_over_the_list(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_edge_window(clock, cx);
        let cx = &mut window_cx;
        let project = open_fixture_project(&shell, cx);
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.sessions.update(cx, |sessions, cx| {
                    sessions.list_tasks(
                        (0..12)
                            .map(|n| {
                                session(
                                    project,
                                    100 + n,
                                    &format!("session {n}"),
                                    n as i64,
                                    TaskStatus::Completed,
                                )
                            })
                            .collect(),
                        cx,
                    )
                });
                shell.edge.open_panel(Panel::List { held: true });
                shell.edge.customize = Some(model::Customize::default());
                cx.notify();
            })
        });
        cx.run_until_parked();
        let (index, submenu) = cx.update(|_, cx| {
            shell
                .read(cx)
                .edge_customize_lines(None, cx)
                .into_iter()
                .enumerate()
                .find_map(|(index, line)| match line {
                    sidebar_customize::Line::Item(sidebar_customize::Item {
                        action: sidebar_customize::CustomizeAction::Open(submenu),
                        ..
                    }) => Some((index, submenu)),
                    _ => None,
                })
                .expect("the menu opens a submenu")
        });
        let (center, pointer, over_row) = cx.update(|_, cx| {
            let shell = shell.read(cx);
            let regions = shell.edge.measured_regions.borrow();
            let item = regions
                .iter()
                .find(|region| region.id == format!("control:customize/{index}"))
                .map(|region| region.rect)
                .expect("the item is on screen");
            let center = (item.x + item.width / 2.0, item.y + item.height / 2.0);
            let over_row = regions.iter().any(|region| {
                region.id.starts_with("row:") && region.rect.contains(center.0, center.1)
            });
            (
                center,
                model::hit(&regions, center).map(str::to_owned),
                over_row,
            )
        });
        assert!(over_row, "the fixture puts a row under the item");
        assert_eq!(pointer, Some(format!("control:customize/{index}")));
        cx.simulate_click(
            gpui::point(px(center.0), px(center.1)),
            gpui::Modifiers::none(),
        );
        cx.run_until_parked();
        cx.update(|_, cx| {
            let edge = &shell.read(cx).edge;
            assert_eq!(edge.panel, Panel::List { held: true });
            assert_eq!(
                edge.customize,
                Some(model::Customize {
                    submenu: Some(submenu)
                })
            );
        });
    }
}

#[cfg(test)]
mod driver_tests {
    use std::rc::Rc;

    use super::super::test_host::{open_edge_window_on, TestEdgePlatform};
    use super::*;
    use crate::edge::option_tap::KeyState;
    use crate::shell::host::ManualClock;

    fn sample(cursor: (f32, f32)) -> model::Sample {
        model::Sample {
            cursor,
            keys: KeyState {
                option: false,
                other_modifier: false,
                key_downs: 0,
            },
            button: false,
            escape: false,
        }
    }

    fn press(shell: &mut ChroShell, window: &mut Window, cx: &mut Context<ChroShell>) {
        let mut input = sample((0., 0.));
        shell.sample_edge_escape(input, window, cx);
        input.escape = true;
        shell.sample_edge_escape(input, window, cx);
        shell.sample_edge_escape(input, window, cx);
    }

    #[gpui::test]
    fn inactive_edge_escape_dismisses_one_layer_per_press(cx: &mut gpui::TestAppContext) {
        use crate::shell::edge_side_panel::{SidePanelHistory, SidePanelTarget};
        let (shell, mut cx) =
            crate::shell::test_host::open_edge_window(Rc::new(ManualClock::new()), cx);
        cx.deactivate_window();
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.edge.hidden = false;
                shell.focus.focus(window, cx);
                let task = TaskId::from_uuid(uuid::Uuid::from_u128(1));
                shell.edge.open_panel(Panel::Session(task.to_string()));
                shell.session_cards.side_panel.history = Some(SidePanelHistory::opened(
                    None,
                    task,
                    SidePanelTarget::Changes {
                        run: backend_protocol::RunId::from_uuid(uuid::Uuid::from_u128(2)),
                        scope: server_contract::DiffScope::Session,
                    },
                ));
                shell.begin_title_edit(task, window, cx);
                press(shell, window, cx);
                assert!(shell.session_ui.title_editing.is_none());
                assert!(shell.session_ui.title_edit_inputs.contains_key(&task));
                shell.edge.customize = Some(Default::default());
                press(shell, window, cx);
                assert!(shell.edge.customize.is_none());
                assert!(shell.session_cards.side_panel.is_open());
                assert!(!shell.edge.escape.key_down());
                press(shell, window, cx);
                assert!(!shell.session_cards.side_panel.is_open());
                assert_ne!(shell.edge.panel, Panel::Closed);
                press(shell, window, cx);
                assert_eq!(shell.edge.panel, Panel::Closed);
                assert!(shell.edge.expanded);
                press(shell, window, cx);
                assert!(!shell.edge.expanded);
                shell.session_icon_picker = Some(task);
                press(shell, window, cx);
                assert_eq!(shell.session_icon_picker, Some(task));
            })
        });
    }

    #[gpui::test]
    fn edge_escape_closes_card_menus_and_list_help_first(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx) =
            crate::shell::test_host::open_edge_window(Rc::new(ManualClock::new()), cx);
        cx.deactivate_window();
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.edge.hidden = false;
                let project = backend_protocol::ProjectId::from_uuid(uuid::Uuid::from_u128(3));
                shell.edge_new_session(Some(project.to_string()), cx);
                let tab_id = shell.session_cards.active_card.unwrap();
                shell.focus.focus(window, cx);
                shell.runtime_menu = Some(RuntimeMenuState {
                    tab_id,
                    view: RuntimeMenuView::Root,
                    active_index: 0,
                    runtime: BaseCodingAgent::ClaudeCode,
                });
                press(shell, window, cx);
                assert!(shell.runtime_menu.is_none());
                shell.execution_menu = Some(ExecutionMenuState {
                    tab_id,
                    view: ExecutionMenuView::Project,
                    active_index: 0,
                });
                press(shell, window, cx);
                assert!(shell.execution_menu.is_none());
                shell.open_conversation_find(tab_id, window, cx);
                press(shell, window, cx);
                assert!(!shell.conversation_views.find_open(tab_id));
                let input = shell.composers[&tab_id].read(cx).focus_handle();
                input.focus(window, cx);
                press(shell, window, cx);
                assert!(shell.focus.is_focused(window));
                assert_eq!(shell.session_cards.active_card, Some(tab_id));
                shell.close_edge_panel(cx);
                shell.edge.open_panel(Panel::List { held: true });
                shell.edge.help = true;
                press(shell, window, cx);
                assert!(!shell.edge.help);
                assert_eq!(shell.edge.panel, Panel::List { held: true });
            })
        });
    }

    /// Lets `by` pass on the edge's clock and the window's timers.
    fn wait(clock: &ManualClock, by: Duration, cx: &mut gpui::VisualTestContext) {
        clock.advance(by);
        cx.executor().advance_clock(by);
        cx.run_until_parked();
    }

    fn steps(shell: &Entity<ChroShell>, cx: &mut gpui::VisualTestContext) -> usize {
        cx.update(|_, cx| shell.read(cx).edge.steps)
    }

    /// The edge steps for input and while a timer is pending, and takes no
    /// step at all while nothing happens.
    #[gpui::test]
    fn the_edge_steps_only_for_input_and_pending_timers(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(ManualClock::new());
        let (samples, input) = futures::channel::mpsc::unbounded();
        let platform = Rc::new(TestEdgePlatform::with_input(input));
        let (shell, mut window_cx) = open_edge_window_on(platform.clone(), clock.clone(), cx);
        let cx = &mut window_cx;
        platform.set_window(
            cx.window_handle()
                .downcast::<ChroShell>()
                .expect("the edge window shows the shell"),
        );
        cx.update(|window, cx| shell.update(cx, |shell, cx| shell.start_edge(window, cx)));
        wait(&clock, Duration::from_millis(100), cx);
        wait(&clock, Duration::from_millis(100), cx);
        let rested = steps(&shell, cx);
        assert!(rested > 0, "the edge steps once it starts");

        for _ in 0..60 {
            wait(&clock, Duration::from_secs(1), cx);
        }
        assert_eq!(steps(&shell, cx), rested, "an idle edge takes no step");

        samples
            .unbounded_send(sample((500.0, 10.0)))
            .expect("the edge listens");
        cx.run_until_parked();
        let after_input = steps(&shell, cx);
        assert!(after_input > rested, "input wakes the edge without a timer");
        cx.update(|_, cx| assert_eq!(shell.read(cx).edge.input, Some(sample((500.0, 10.0)))));

        cx.update(|_, cx| {
            shell.update(cx, |shell, _| {
                let now = shell.edge.now();
                shell.edge.delays.schedule_collapse(now);
                shell.wake_edge();
            })
        });
        cx.run_until_parked();
        for _ in 0..3 {
            wait(&clock, EDGE_STEP_INTERVAL, cx);
        }
        assert!(
            steps(&shell, cx) >= after_input + 3,
            "a pending delay keeps the edge stepping"
        );
        wait(&clock, Duration::from_millis(model::IDLE_COLLAPSE_MS), cx);
        cx.update(|_, cx| assert!(!shell.read(cx).edge.delays.armed()));
        let settled = steps(&shell, cx);
        for _ in 0..10 {
            wait(&clock, Duration::from_secs(1), cx);
        }
        assert_eq!(
            steps(&shell, cx),
            settled,
            "the edge rests once the delay is over"
        );
    }
}
