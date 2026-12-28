//! Right dock layout, resizing, and panel rendering.

mod change_list;
mod commit_box;
mod file_scope_picker;
mod scope;
mod target_picker;

pub(super) use change_list::ChangeListState;
use change_list::{ChangeListModel, ChangeListRow, ChangeListView, ChangeSection};
use commit_box::CommitBoxModel;
pub(super) use commit_box::{MESSAGE_MAX_HEIGHT, MESSAGE_MIN_HEIGHT};
pub(super) use scope::*;
use target_picker::BranchRowModel;
pub(super) use target_picker::ReviewTargetMenu;

use super::*;
use crate::motion::{
    framer_ease_out, framer_spring_bounce_progress, framer_spring_no_bounce_progress,
    tailwind_ease_out, Motion, TweenExt,
};
use gpui::uniform_list;

pub(super) const DOCK_RESIZE_HIT_WIDTH: f32 = 8.0;
pub(super) const DOCK_RESIZE_LINE_WIDTH: f32 = 1.0;
pub(super) const RESIZE_HANDLE_HOVER_ALPHA: f32 = 0.46;
pub(super) const RESIZE_HANDLE_ACTIVE_ALPHA: f32 = 0.64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ResizeHandleTransition {
    visible: bool,
    generation: u64,
}

#[derive(Default)]
pub(super) struct ResizeHandleState {
    hovered: HashSet<String>,
    transitions: HashMap<String, ResizeHandleTransition>,
    generation: u64,
}

/// The integration buttons stay visible even when unavailable, so each one has
/// to say why it is inert rather than leaving the user guessing.
/// The accessibility scope of the file tree panel's rows.
pub(super) const FILE_TREE_ACCESSIBILITY_SCOPE: &str = "right-dock.file-tree";
/// The accessibility scope of the source control panel's controls.
pub(super) const SOURCE_CONTROL_ACCESSIBILITY_SCOPE: &str = "right-dock.source-control";

/// How a file row names its change to assistive technology.
fn review_change_label(change: ReviewChangeKind) -> &'static str {
    match change {
        ReviewChangeKind::Added => "added",
        ReviewChangeKind::Untracked => "untracked",
        ReviewChangeKind::Modified => "modified",
        ReviewChangeKind::Deleted => "deleted",
        ReviewChangeKind::Renamed => "renamed",
        ReviewChangeKind::Copied => "copied",
        ReviewChangeKind::TypeChange => "type changed",
        ReviewChangeKind::Unknown => "changed",
    }
}

pub(super) fn rebase_hint(blocked: bool, target: Option<&str>, behind: usize) -> String {
    let Some(target) = target.filter(|_| !blocked) else {
        return integration_unavailable_hint(blocked);
    };
    if behind == 0 {
        format!("Already up to date with {target}")
    } else {
        format!("Replay this branch on top of {target}")
    }
}

pub(super) fn merge_has_work(commits_ahead: usize, has_changes_to_merge: Option<bool>) -> bool {
    commits_ahead > 0 && has_changes_to_merge != Some(false)
}

pub(super) fn merge_hint(
    blocked: bool,
    target: Option<&str>,
    ahead: usize,
    has_changes_to_merge: Option<bool>,
    behind: usize,
) -> String {
    let Some(target) = target.filter(|_| !blocked) else {
        return integration_unavailable_hint(blocked);
    };
    if ahead == 0 {
        "No commits to merge yet".into()
    } else if !merge_has_work(ahead, has_changes_to_merge) {
        format!("These commits add no changes to {target}")
    } else if behind > 0 {
        format!("Replay this branch on top of {target}, then merge it")
    } else {
        format!("Merge this branch into {target}")
    }
}

fn integration_unavailable_hint(blocked: bool) -> String {
    if blocked {
        "Resolve the in-progress rebase first".to_string()
    } else {
        "Waiting for the run's target branch".to_string()
    }
}

pub(super) fn resize_handle_transition_alpha(visible: bool, progress: f32) -> f32 {
    RESIZE_HANDLE_HOVER_ALPHA * message_action_transition_opacity(visible, progress)
}

impl ChroShell {
    pub(super) fn right_dock(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let active = self
            .workspace
            .chrome
            .right_dock
            .active_panel
            .unwrap_or(RightDockPanel::FileTree);
        let panels = [
            RightDockPanel::FileTree,
            RightDockPanel::Search,
            RightDockPanel::SourceControl,
        ];
        let active_index = if self.capture_panel_open {
            3
        } else {
            panels
                .iter()
                .position(|panel| *panel == active)
                .unwrap_or(0)
        };
        let segment_state = ui_core::SegmentedControlState {
            hovered_index: self.right_panel_hovered_index,
            focused_index: self
                .right_panel_segment_focus
                .is_focused(window)
                .then_some(self.right_panel_focused_index.min(panels.len())),
            ..ui_core::SegmentedControlState::new(panels.len() + 1, Some(active_index))
        };
        div()
            .relative()
            .w(px(self.workspace.chrome.right_dock.width))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .min_w_0()
            .document_child(
                div()
                    .h(px(44.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(8.0))
                    .document_child(
                        div()
                            .id("right-panel-segments")
                            .relative()
                            .track_focus(&self.right_panel_segment_focus)
                            .tab_index(0)
                            .key_context("RightPanelSegments")
                            .on_key_down(cx.listener(Self::on_right_panel_segment_key_down))
                            .flex()
                            .items_center()
                            .gap(px(ui_core::SEGMENTED_GEOMETRY.track_gap))
                            .p(px(ui_core::SEGMENTED_GEOMETRY.track_padding))
                            .rounded_full()
                            .bg(p::hover())
                            .on_hover(cx.listener(|shell, hovered: &bool, _window, cx| {
                                if !*hovered {
                                    shell.right_panel_hovered_index = None;
                                    cx.notify();
                                }
                            }))
                            .document_child(self.right_panel_segment_layers(segment_state))
                            .document_child(self.right_panel_segment(
                                0,
                                Some(RightDockPanel::FileTree),
                                "list-tree",
                                segment_state,
                                cx,
                            ))
                            .document_child(self.right_panel_segment(
                                1,
                                Some(RightDockPanel::Search),
                                "search",
                                segment_state,
                                cx,
                            ))
                            .document_child(self.right_panel_segment(
                                2,
                                Some(RightDockPanel::SourceControl),
                                "git-branch",
                                segment_state,
                                cx,
                            ))
                            .document_child(self.right_panel_segment(
                                3,
                                None,
                                "monitor",
                                segment_state,
                                cx,
                            )),
                    ),
            )
            .document_child(if self.capture_panel_open {
                self.capture_history(cx)
            } else {
                self.right_panel_content(active, window, cx)
            })
            .document_child(self.dock_resize_handle(DockSide::Right, cx))
            .into_any_element()
    }

    fn right_panel_segment_layers(&self, state: ui_core::SegmentedControlState) -> AnyElement {
        let geometry = ui_core::SEGMENTED_GEOMETRY;
        let selected = state.selected_index.unwrap_or(0);
        let left_for = |index: usize| {
            geometry.track_padding + index as f32 * (geometry.segment_width + geometry.track_gap)
        };
        let hovering = state.hovered_index.is_some_and(|index| index != selected);
        let pill = || {
            div()
                .absolute()
                .top(px(geometry.track_padding))
                .w(px(geometry.segment_width))
                .h(px(geometry.segment_height))
                .rounded_full()
        };
        let mut hover_color = p::text();
        hover_color.a = 0.06;
        let hover_target = if state.hovered_index.is_some() {
            self.right_panel_hover_pill_index.unwrap_or(selected)
        } else {
            selected
        };
        let fast = Motion::new(100, framer_spring_no_bounce_progress);
        let selected_motion = Motion::new(220, framer_spring_bounce_progress);
        div()
            .absolute()
            .inset_0()
            .document_child(
                div()
                    .absolute()
                    .inset_0()
                    .document_child(
                        pill()
                            .bg(p::card_bg())
                            .shadow_sm()
                            .outline(gpui::Outline {
                                color: p::card_border_alpha(0.5).into(),
                                width: px(1.0),
                                offset: px(0.0),
                            })
                            .tween_with(
                                "selected-position",
                                left_for(selected),
                                selected_motion,
                                |pill, left| pill.left(px(left)),
                            ),
                    )
                    .tween_with(
                        "selected-opacity",
                        if hovering { 0.85 } else { 1.0 },
                        Motion::new(80, framer_ease_out),
                        |layer, opacity| layer.opacity(opacity),
                    ),
            )
            .document_child(
                div()
                    .absolute()
                    .inset_0()
                    .document_child(pill().bg(hover_color).tween_with(
                        "hover-position",
                        left_for(hover_target),
                        if state.hovered_index.is_some() {
                            fast
                        } else {
                            selected_motion
                        },
                        |pill, left| pill.left(px(left)),
                    ))
                    .tween_with(
                        "hover-opacity",
                        if hovering { 1.0 } else { 0.0 },
                        Motion::new(if hovering { 80 } else { 60 }, framer_ease_out),
                        |layer, opacity| layer.opacity(opacity),
                    ),
            )
            .document_child(
                div()
                    .absolute()
                    .inset_0()
                    .document_child(
                        pill()
                            .top(px(geometry.track_padding - 2.0))
                            .w(px(geometry.segment_width + 4.0))
                            .h(px(geometry.segment_height + 4.0))
                            .border_1()
                            .border_color(p::primary_alpha(1.0))
                            .tween_with(
                                "focus-position",
                                left_for(self.right_panel_focused_index) - 2.0,
                                fast,
                                |ring, left| ring.left(px(left)),
                            ),
                    )
                    .tween_with(
                        "focus-opacity",
                        if state.focused_index.is_some() {
                            1.0
                        } else {
                            0.0
                        },
                        Motion::new(
                            if state.focused_index.is_some() { 0 } else { 80 },
                            framer_ease_out,
                        ),
                        |layer, opacity| layer.opacity(opacity),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn right_panel_segment(
        &self,
        index: usize,
        panel: Option<RightDockPanel>,
        icon_name: &'static str,
        state: ui_core::SegmentedControlState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = state.selected_index == Some(index);
        let tooltip = match panel {
            Some(RightDockPanel::FileTree) => self.text(T::FilesPanelTitle),
            Some(RightDockPanel::Search) => self.text(T::SearchFiles),
            Some(RightDockPanel::SourceControl) => self.text(T::SourceControl),
            None => self.text(T::CaptureBrowser),
        };
        div()
            .id(SharedString::from(panel.map_or_else(
                || "right-panel-browser".to_owned(),
                |panel| format!("right-panel-{panel:?}"),
            )))
            .flex()
            .items_center()
            .justify_center()
            .w(px(ui_core::SEGMENTED_GEOMETRY.segment_width))
            .h(px(ui_core::SEGMENTED_GEOMETRY.segment_height))
            .rounded_full()
            .cursor_pointer()
            .active(|style| style.bg(p::pressed()))
            .on_hover(cx.listener(move |shell, hovered: &bool, _window, cx| {
                if *hovered {
                    shell.right_panel_hovered_index = Some(index);
                    if !selected {
                        shell.right_panel_hover_pill_index = Some(index);
                    }
                    cx.notify();
                }
            }))
            .tooltip_text(cx, tooltip, ui_core::MOTION.tooltip_dense_delay)
            .on_click(cx.listener(move |shell, _event, window, cx| {
                shell.right_panel_focused_index = index;
                if let Some(panel) = panel {
                    shell.select_right_panel(panel, window, cx)
                } else {
                    shell.open_captures(cx)
                }
            }))
            .document_child(div().tween_with(
                "segment-stroke",
                state.icon_stroke_width(index),
                Motion::new(100, crate::motion::ui_standard_ease),
                move |element, width| {
                    element.document_child(crate::icons::icon_with_stroke(
                        icon_name,
                        ui_core::SEGMENTED_GEOMETRY.icon_size,
                        if selected { p::text() } else { p::icon_fg() },
                        width,
                    ))
                },
            ))
            .into_any_element()
    }

    pub(super) fn on_right_panel_segment_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panels = [
            RightDockPanel::FileTree,
            RightDockPanel::Search,
            RightDockPanel::SourceControl,
        ];
        let key = event.keystroke.key.to_lowercase();
        if let RightPanelSegmentKeyAction::Move(command) = right_panel_segment_key_action(&key) {
            let mut state = ui_core::SegmentedControlState::new(panels.len() + 1, None);
            if let Some(index) =
                state.move_focus(self.right_panel_focused_index.min(panels.len()), command)
            {
                self.right_panel_focused_index = index;
                cx.notify();
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if right_panel_segment_key_action(&key) == RightPanelSegmentKeyAction::Activate {
            if let Some(panel) = panels.get(self.right_panel_focused_index) {
                self.select_right_panel(*panel, window, cx)
            } else {
                self.open_captures(cx)
            }
            window.prevent_default();
            cx.stop_propagation();
        }
    }

    pub(super) fn open_review_diff(
        &mut self,
        scope: backend_protocol::GitScope,
        reveal_path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let kind = match scope {
            backend_protocol::GitScope::Project(project_id) => TabKind::ProjectDiff { project_id },
            backend_protocol::GitScope::Run(run_id) => TabKind::Diff { run_id },
        };
        self.workspace
            .layout
            .open_tab(kind, OpenTabOptions::default());
        if let Some(path) = reveal_path {
            let path = path.trim_start_matches('/').to_string();
            if !path.is_empty() {
                self.diff_reveal_sequence = self.diff_reveal_sequence.wrapping_add(1);
                self.diff_reveal = Some(DiffRevealRequest {
                    scope,
                    path: path.clone(),
                    token: self.diff_reveal_sequence,
                });
                self.expanded_diff_files.insert((scope, path));
            }
        } else {
            self.diff_reveal = None;
        }
        self.api
            .request_review_refresh(scope, crate::review_state::RefreshTrigger::Background);
        self.resolve_pending_diff_reveal(cx);
        self.persist_workspace_ui();
        cx.notify();
    }

    pub(super) fn cancel_diff_reveal(&mut self, scope: backend_protocol::GitScope) {
        if self
            .diff_reveal
            .as_ref()
            .is_some_and(|request| request.scope == scope)
        {
            self.diff_reveal = None;
        }
    }

    pub(super) fn resolve_pending_diff_reveal(&mut self, cx: &mut Context<Self>) {
        let Some(request) = self.diff_reveal.clone() else {
            return;
        };
        if request.token == self.diff_reveal_started_token {
            return;
        }
        let entries =
            Self::review_diff_entries(self.workspace_store.read(cx).reviews(), request.scope);
        let paths = entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();
        let Some((index, matched_path, _)) = resolve_diff_reveal_path(
            Some(&request),
            request.scope,
            &paths,
            self.diff_reveal_started_token,
        ) else {
            return;
        };
        let item_count = entries.len();
        self.expanded_diff_files
            .insert((request.scope, matched_path));
        let state = self.diff_list_state(request.scope, item_count);
        state.splice(index..index + 1, 1);
        state.scroll_to(ListOffset {
            item_ix: index,
            offset_in_item: px(0.0),
        });
        self.diff_reveal_started_token = request.token;
        cx.notify();

        let clock = ShellHost::clock(cx);
        cx.spawn(async move |shell, cx| {
            let started = clock.monotonic();
            let mut settler = DiffRevealSettler::default();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let step = shell.update(cx, |shell, cx| {
                    if shell
                        .diff_reveal
                        .as_ref()
                        .is_none_or(|active| active.token != request.token)
                    {
                        return DiffRevealStep::Cancelled;
                    }
                    let entries = Self::review_diff_entries(
                        shell.workspace_store.read(cx).reviews(),
                        request.scope,
                    );
                    let Some(index) = entries.iter().position(|entry| {
                        entry.path.trim_start_matches('/') == request.path.trim_start_matches('/')
                    }) else {
                        return DiffRevealStep::Waiting;
                    };
                    let state = shell.diff_list_state(request.scope, entries.len());
                    state.scroll_to(ListOffset {
                        item_ix: index,
                        offset_in_item: px(0.0),
                    });
                    let viewport = state.viewport_bounds();
                    let maximum = state.max_offset_for_scrollbar();
                    let offset = state.scroll_px_offset_for_scrollbar();
                    let content_height = f32::from(viewport.size.height + maximum.y);
                    let at_bottom = (-f32::from(offset.y) - f32::from(maximum.y)).abs() <= 1.0;
                    let aligned = state.bounds_for_item(index).is_some_and(|bounds| {
                        let delta = f32::from(bounds.top() - viewport.top());
                        delta.abs() <= 1.0 || (delta > 0.0 && at_bottom)
                    });
                    cx.notify();
                    DiffRevealStep::Measured {
                        aligned,
                        content_height,
                    }
                });
                let Ok(step) = step else {
                    break;
                };
                let (aligned, content_height) = match step {
                    DiffRevealStep::Cancelled => break,
                    DiffRevealStep::Waiting => {
                        if clock.monotonic().saturating_duration_since(started)
                            >= Duration::from_secs(2)
                        {
                            let _ = shell.update(cx, |shell, _cx| {
                                if shell.diff_reveal.as_ref().map(|active| active.token)
                                    == Some(request.token)
                                {
                                    shell.diff_reveal = None;
                                }
                            });
                            break;
                        }
                        settler = DiffRevealSettler::default();
                        continue;
                    }
                    DiffRevealStep::Measured {
                        aligned,
                        content_height,
                    } => (aligned, content_height),
                };
                if settler.observe(aligned, content_height)
                    || clock.monotonic().saturating_duration_since(started)
                        >= Duration::from_secs(2)
                {
                    let _ = shell.update(cx, |shell, _cx| {
                        if shell.diff_reveal.as_ref().map(|active| active.token)
                            == Some(request.token)
                        {
                            shell.diff_reveal = None;
                        }
                    });
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn open_review_file(
        &mut self,
        scope: backend_protocol::GitScope,
        path: String,
        cx: &mut Context<Self>,
    ) {
        let task_run_id = match scope {
            backend_protocol::GitScope::Run(run_id) => Some(run_id),
            backend_protocol::GitScope::Project(_) => None,
        };
        self.open_conversation_file_path(path, task_run_id, cx);
    }

    pub(super) fn request_review_action(
        &mut self,
        scope: backend_protocol::GitScope,
        action: ReviewAction,
        cx: &mut Context<Self>,
    ) {
        if matches!(action, ReviewAction::AbortConflicts) {
            if let backend_protocol::GitScope::Run(run_id) = scope {
                if self.run_by_id(run_id, cx).is_some_and(|run| {
                    self.sessions
                        .read(cx)
                        .streaming_run_ids()
                        .contains_key(&run.task_id)
                        || self
                            .sessions
                            .read(cx)
                            .task_runs()
                            .get(&run.task_id)
                            .is_some_and(|state| {
                                state.runs().iter().any(|run| {
                                    matches!(
                                        run.status,
                                        backend_protocol::RunStatus::Running
                                            | backend_protocol::RunStatus::Pending
                                    )
                                })
                            })
                }) {
                    return;
                }
            }
        }
        if matches!(
            action,
            ReviewAction::DiscardAll | ReviewAction::DiscardFiles(_)
        ) {
            let targets = match &action {
                ReviewAction::DiscardFiles(paths) => paths.clone(),
                ReviewAction::DiscardAll => self
                    .workspace_store
                    .read(cx)
                    .reviews()
                    .state(scope)
                    .and_then(|review| review.snapshot.status.as_ref())
                    .map(|status| {
                        status
                            .status
                            .modified
                            .iter()
                            .map(|file| file.path.clone())
                            .chain(status.status.untracked.iter().cloned())
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            if targets.is_empty() {
                return;
            }
            self.pending_destructive_action = Some(PendingDestructiveAction::DiscardChanges {
                scope,
                action,
                targets,
            });
            self.confirmation_focus = ConfirmationButton::Cancel;
            cx.notify();
            return;
        }
        self.execute_review_action(scope, action, cx);
    }

    pub(super) fn execute_review_action(
        &mut self,
        scope: backend_protocol::GitScope,
        action: ReviewAction,
        cx: &mut Context<Self>,
    ) {
        if self.api.request_review_action(scope, action) {
            cx.notify();
        }
    }

    pub(super) fn toggle_source_control_view_mode(&mut self, cx: &mut Context<Self>) {
        self.source_control_tree_mode = !self.source_control_tree_mode;
        let value = serde_json::Value::String(
            if self.source_control_tree_mode {
                "tree"
            } else {
                "list"
            }
            .into(),
        );
        self.draft_ui_state
            .insert(SOURCE_CONTROL_VIEW_MODE_KEY.into(), value.clone());
        self.api
            .set_ui_value(SOURCE_CONTROL_VIEW_MODE_KEY.into(), Some(value));
        cx.notify();
    }

    /// A warning that stays until dismissed or replaced.
    pub(super) fn show_lasting_toast(&mut self, title: String, cx: &mut Context<Self>) {
        self.toast_generation = self.toast_generation.wrapping_add(1);
        self.toast = Some(ShellToast {
            generation: self.toast_generation,
            title,
            warning: true,
            description: None,
            action: None,
        });
        cx.notify();
    }

    pub(super) fn show_toast(&mut self, title: String, warning: bool, cx: &mut Context<Self>) {
        self.toast_generation = self.toast_generation.wrapping_add(1);
        let generation = self.toast_generation;
        self.toast = Some(ShellToast {
            generation,
            title,
            warning,
            description: None,
            action: None,
        });
        cx.notify();
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            let _ = shell.update(cx, |shell, cx| {
                if shell.toast.as_ref().map(|toast| toast.generation) == Some(generation) {
                    shell.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn flash_merge_success(
        &mut self,
        scope: backend_protocol::GitScope,
        cx: &mut Context<Self>,
    ) {
        let generation = self
            .merge_success_generations
            .get(&scope)
            .copied()
            .unwrap_or_default()
            .wrapping_add(1);
        self.merge_success_generations.insert(scope, generation);
        cx.notify();
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = shell.update(cx, |shell, cx| {
                if shell.merge_success_generations.get(&scope) == Some(&generation) {
                    shell.merge_success_generations.remove(&scope);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn apply_review_action_result(
        &mut self,
        result: crate::services::ReviewActionResult,
        cx: &mut Context<Self>,
    ) {
        // A landed commit empties the box; a refused one (a failing hook, say)
        // keeps the draft so it can be fixed and committed again.
        if result.operation == ReviewOperation::Commit && result.result.is_ok() {
            if let Some(input) = self.review_commit_inputs.get(&result.scope) {
                input.update(cx, |input, cx| input.set_content("", cx));
            }
        }
        match result.result {
            Ok(()) => match result.operation {
                ReviewOperation::Push => {
                    let message = self.text(T::GitPushSuccessTitle).into();
                    self.show_toast(message, false, cx);
                }
                ReviewOperation::Pull => {
                    let message = self.text(T::GitPullSuccessTitle).into();
                    self.show_toast(message, false, cx);
                }
                ReviewOperation::Merge => self.flash_merge_success(result.scope, cx),
                _ => {}
            },
            Err(error) => self.show_toast(
                crate::git_error::resolve_git_error(
                    &error,
                    review_operation_error_fallback(result.operation, self.locale()),
                    self.locale(),
                ),
                true,
                cx,
            ),
        }
    }

    pub(super) fn review_action_button(
        &self,
        scope: backend_protocol::GitScope,
        spec: ReviewActionButtonSpec,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ReviewActionButtonSpec {
            id,
            icon_name,
            tooltip,
            count,
            disabled,
            action,
        } = spec;
        let node = {
            let action = action.clone();
            super::accessibility::painted::PaintedNode::button(
                tooltip,
                move |shell, _window, cx| shell.request_review_action(scope, (*action).clone(), cx),
            )
            .state(crate::accessibility::NodeState {
                disabled,
                ..Default::default()
            })
        };
        let key = id.clone();
        let button = div()
            .id(SharedString::from(id))
            .h(px(28.0))
            .min_w(px(28.0))
            .px(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(3.0))
            .rounded(px(6.0))
            .text_size(px(10.0))
            .text_color(p::muted())
            .when(disabled, |button| button.opacity(0.4))
            .when(!disabled, |button| {
                button
                    .cursor_pointer()
                    .hover(|style| style.bg(p::hover()).text_color(p::text()))
                    .active(|style| style.bg(p::pressed()))
                    .on_click(cx.listener(move |shell, _event, _window, cx| {
                        cx.stop_propagation();
                        shell.request_review_action(scope, (*action).clone(), cx)
                    }))
            })
            .tooltip_text(cx, tooltip, ui_core::MOTION.tooltip_dense_delay)
            .document_child(icon(icon_name, 15.0, p::icon_fg()))
            .when_some(count, |button, count| {
                button.document_child(count.to_string())
            });
        self.accessible(key, node, button)
    }

    /// One changed file: its file-type icon, the name tinted by its change,
    /// the folder dimmed beside it in the flat list, line counts, then a
    /// framed status badge. Row actions float over the counts on hover
    /// instead of reserving width, so the name keeps the room.
    pub(super) fn review_file_row(
        &self,
        scope: backend_protocol::GitScope,
        row: ReviewFileRow,
        layout: ReviewFileRowLayout,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const ROW_PADDING_RIGHT: f32 = 6.0;
        const ROW_GAP: f32 = 7.0;
        const STATUS_WIDTH: f32 = REVIEW_BADGE_SIZE;
        let change = row.change_kind();
        let change_color = review_change_color(change);
        let file_name = row.file_name().to_string();
        let directory = match layout {
            ReviewFileRowLayout::List => row.directory().map(str::to_string),
            ReviewFileRowLayout::Tree { .. } => None,
        };
        let indent = match layout {
            ReviewFileRowLayout::List => 0,
            ReviewFileRowLayout::Tree { depth } => depth,
        };
        let path = row.path.clone();
        let scope_key = review_scope_key(scope);
        let open_path = path.clone();
        let file_path = path.clone();
        let discard_path = path.clone();
        let mutation = if row.staged {
            ReviewAction::Unstage(vec![path.clone()])
        } else {
            ReviewAction::Stage(vec![path.clone()])
        };
        let comment_count = self.review_drafts.count_in(scope, &row.path);
        let row_label = format!("{}, {}", row.path, review_change_label(change));
        let row_node = {
            let path = path.clone();
            super::accessibility::painted::PaintedNode::pressable(
                accesskit::Role::ListItem,
                row_label,
                move |shell, _window, cx| shell.open_review_diff(scope, Some(path.clone()), cx),
            )
        };
        let open_node = {
            let path = path.clone();
            super::accessibility::painted::PaintedNode::button(
                "Open File",
                move |shell, _window, cx| shell.open_review_file(scope, path.clone(), cx),
            )
        };
        let discard_node = {
            let path = path.clone();
            super::accessibility::painted::PaintedNode::button(
                "Discard Changes",
                move |shell, _window, cx| {
                    shell.request_review_action(
                        scope,
                        ReviewAction::DiscardFiles(vec![path.clone()]),
                        cx,
                    )
                },
            )
        };
        let stage_node = {
            let mutation = mutation.clone();
            super::accessibility::painted::PaintedNode::button(
                if row.staged {
                    "Unstage Changes"
                } else {
                    "Stage Changes"
                },
                move |shell, _window, cx| shell.request_review_action(scope, mutation.clone(), cx),
            )
        };
        let action_button = |id: String, icon_name: &'static str| {
            div()
                .id(SharedString::from(id))
                .size(px(20.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .cursor_pointer()
                .hover(|style| style.bg(p::row_action_hover()))
                .document_child(icon(icon_name, 12.0, p::muted()))
        };
        let actions = div()
            .h_full()
            .flex()
            .items_center()
            .gap(px(2.0))
            .pl(px(4.0))
            .bg(p::hover())
            .document_child(
                self.accessible(
                    format!("review-open-file-{scope_key}-{path}"),
                    open_node,
                    action_button(
                        format!("review-open-file-{scope_key}-{path}"),
                        "external-link",
                    )
                    .on_click(cx.listener(
                        move |shell, _event, _window, cx| {
                            shell.open_review_file(scope, file_path.clone(), cx)
                        },
                    )),
                ),
            )
            .when(!row.staged, |actions| {
                actions.document_child(
                    self.accessible(
                        format!("review-discard-{scope_key}-{path}"),
                        discard_node,
                        action_button(format!("review-discard-{scope_key}-{path}"), "rotate-ccw")
                            .on_click(cx.listener(move |shell, _event, _window, cx| {
                                shell.request_review_action(
                                    scope,
                                    ReviewAction::DiscardFiles(vec![discard_path.clone()]),
                                    cx,
                                )
                            })),
                    ),
                )
            })
            .document_child(
                self.accessible(
                    format!("review-stage-{scope_key}-{path}"),
                    stage_node,
                    action_button(
                        format!("review-stage-{scope_key}-{path}"),
                        if row.staged { "minus" } else { "plus" },
                    )
                    .on_click(cx.listener(
                        move |shell, _event, _window, cx| {
                            shell.request_review_action(scope, mutation.clone(), cx)
                        },
                    )),
                ),
            );
        let row_key = format!("review-file-{scope_key}-{path}");
        let row = div()
            .id(SharedString::from(format!(
                "review-file-{scope_key}-{path}"
            )))
            .group("review-file")
            .relative()
            // Full width, so the path truncates and the counts, comment
            // badge and status line up at the right edge.
            .w_full()
            .h(px(REVIEW_ROW_HEIGHT))
            .flex()
            .items_center()
            .gap(px(ROW_GAP))
            .pl(px(review_tree_indent(indent)))
            .pr(px(ROW_PADDING_RIGHT))
            .rounded(px(4.0))
            .text_size(px(13.0))
            .hover(|style| style.bg(p::hover()))
            .children(review_indent_guides(indent))
            .document_child(crate::file_type_icons::render(
                &row.path,
                15.0,
                p::text(),
                p::muted(),
            ))
            .document_child(
                div()
                    .id(SharedString::from(format!(
                        "review-open-diff-{scope_key}-{path}"
                    )))
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .items_baseline()
                    .gap(px(6.0))
                    .overflow_hidden()
                    .cursor_pointer()
                    .on_click(cx.listener(move |shell, _event, _window, cx| {
                        shell.open_review_diff(scope, Some(open_path.clone()), cx)
                    }))
                    .document_child(
                        div()
                            .flex_shrink_0()
                            .max_w_full()
                            .truncate()
                            .text_color(change_color)
                            .when(change == ReviewChangeKind::Deleted, |name| {
                                name.line_through()
                            })
                            .document_child(file_name),
                    )
                    .when_some(directory, |label, directory| {
                        label.document_child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(p::quiet_text())
                                .document_child(directory),
                        )
                    }),
            )
            .children(self.review_count_badge(comment_count))
            .when(row.additions > 0 || row.deletions > 0, |item| {
                item.document_child(
                    div()
                        .flex_none()
                        .flex()
                        .gap(px(4.0))
                        .text_size(px(12.0))
                        .when(row.additions > 0, |counts| {
                            counts.document_child(
                                div()
                                    .text_color(p::added())
                                    .document_child(format!("+{}", row.additions)),
                            )
                        })
                        .when(row.deletions > 0, |counts| {
                            counts.document_child(
                                div()
                                    .text_color(p::deleted())
                                    .document_child(format!("-{}", row.deletions)),
                            )
                        }),
                )
            })
            .document_child(review_status_badge(
                format!("review-badge-{scope_key}-{path}"),
                change,
                self.text(change.description()),
                cx,
            ))
            .document_child(
                // The dock is a flat surface, so painting it under the hover
                // fill reproduces the hovered row exactly and hides the counts.
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(ROW_PADDING_RIGHT + STATUS_WIDTH + ROW_GAP / 2.0))
                    .bg(p::workspace_bg())
                    .invisible()
                    .group_hover("review-file", |style| style.visible())
                    .document_child(actions),
            );
        self.accessible(row_key, row_node, row)
    }

    /// The changed files as a virtual list: only the rows in the viewport
    /// are built, laid out and published, so the panel costs the same with
    /// ten changes or ten thousand.
    fn change_list(
        &self,
        scope: backend_protocol::GitScope,
        list: ChangeListView,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ChangeListView {
            model,
            rows,
            scroll,
        } = list;
        let scrollbar = scroll.0.borrow().base_handle.clone();
        let shell = cx.weak_entity();
        let scope_key = review_scope_key(scope);
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .document_child(
                uniform_list(
                    SharedString::from(format!("review-file-list-{scope_key}")),
                    rows.len(),
                    move |range, _window, cx| {
                        shell
                            .update(cx, |shell, cx| {
                                rows[range]
                                    .iter()
                                    .map(|row| shell.change_list_row(scope, row, &model, busy, cx))
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_else(|_| Vec::new())
                    },
                )
                .track_scroll(&scroll)
                .size_full()
                .p(px(8.0)),
            )
            .document_child(
                super::render::scroll_handle_scrollbar(
                    SharedString::from(format!("review-file-list-scrollbar-{scope_key}")),
                    scrollbar,
                )
                .auto_hide(Duration::from_millis(600)),
            )
            .into_any_element()
    }

    /// The element for one row of the change list. Rows are built only
    /// for the range the list shows, so this runs a screenful of times per
    /// frame however many files changed.
    pub(super) fn change_list_row(
        &self,
        scope: backend_protocol::GitScope,
        row: &ChangeListRow,
        model: &ChangeListModel,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match row {
            ChangeListRow::Section {
                section,
                count,
                collapsed,
            } => self.change_list_section_row(scope, *section, *count, *collapsed, model, busy, cx),
            ChangeListRow::Folder {
                section,
                key,
                name,
                depth,
                collapsed,
            } => self.change_list_folder_row(scope, *section, key, name, *depth, *collapsed, cx),
            ChangeListRow::File { row, layout } => {
                self.review_file_row(scope, row.clone(), *layout, cx)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn change_list_section_row(
        &self,
        scope: backend_protocol::GitScope,
        section: ChangeSection,
        count: usize,
        collapsed: bool,
        model: &ChangeListModel,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = section.key();
        let scope_key = review_scope_key(scope);
        let title = match section {
            ChangeSection::Staged => "Staged Changes",
            ChangeSection::All | ChangeSection::Unstaged => self.text(T::FileChangesLabel),
        };
        let mut actions = Vec::new();
        match section {
            ChangeSection::All => {}
            ChangeSection::Staged => {
                if let Some(action) = model.unstage_all.clone() {
                    actions.push(ReviewActionButtonSpec {
                        id: format!("review-section-unstage-all-{scope_key}"),
                        icon_name: "minus",
                        tooltip: "Unstage All",
                        count: None,
                        disabled: busy,
                        action,
                    });
                }
            }
            ChangeSection::Unstaged => {
                if let Some(action) = model.stage_all.clone() {
                    actions.push(ReviewActionButtonSpec {
                        id: format!("review-section-discard-all-{scope_key}"),
                        icon_name: "rotate-ccw",
                        tooltip: "Discard All",
                        count: None,
                        disabled: busy,
                        action: Rc::new(ReviewAction::DiscardAll),
                    });
                    actions.push(ReviewActionButtonSpec {
                        id: format!("review-section-stage-all-{scope_key}"),
                        icon_name: "plus",
                        tooltip: "Stage All",
                        count: None,
                        disabled: busy,
                        action,
                    });
                }
            }
        }
        let action_elements = actions
            .into_iter()
            .map(|action| self.review_action_button(scope, action, cx))
            .collect::<Vec<_>>();
        let label = format!("{title} ({count})");
        self.accessible(
            format!("review-section-{scope_key}-{key}"),
            super::accessibility::painted::PaintedNode::button(
                label.clone(),
                move |shell, _window, cx| shell.toggle_change_list_section(scope, section, cx),
            )
            .state(crate::accessibility::NodeState {
                expanded: Some(!collapsed),
                ..Default::default()
            }),
            div()
                .id(SharedString::from(format!(
                    "review-section-{scope_key}-{key}"
                )))
                .h(px(REVIEW_ROW_HEIGHT))
                .flex()
                .items_center()
                .gap(px(5.0))
                .px(px(7.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .text_size(px(11.0))
                .text_color(p::muted())
                .hover(|style| style.bg(p::hover()))
                .on_click(cx.listener(move |shell, _event, _window, cx| {
                    shell.toggle_change_list_section(scope, section, cx)
                }))
                .document_child(crate::icons::disclosure_chevron(
                    !collapsed,
                    13.0,
                    p::chevron(),
                    crate::motion::Motion::new(150, crate::motion::ui_standard_ease),
                ))
                .document_child(div().flex_1().document_child(label))
                .children(action_elements),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn change_list_folder_row(
        &self,
        scope: backend_protocol::GitScope,
        section: ChangeSection,
        key: &str,
        name: &str,
        depth: usize,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = format!(
            "review-folder-{}-{}-{key}",
            review_scope_key(scope),
            section.key()
        );
        let folder_node = {
            let key = key.to_owned();
            super::accessibility::painted::PaintedNode::pressable(
                accesskit::Role::TreeItem,
                name.to_owned(),
                move |shell, _window, cx| {
                    shell.toggle_change_list_folder(scope, section, key.clone(), cx)
                },
            )
            .state(crate::accessibility::NodeState {
                expanded: Some(!collapsed),
                ..Default::default()
            })
        };
        let key = key.to_owned();
        self.accessible(
            id.clone(),
            folder_node,
            div()
                .id(SharedString::from(id))
                .relative()
                .h(px(REVIEW_ROW_HEIGHT))
                .flex()
                .items_center()
                .gap(px(7.0))
                .pl(px(review_tree_indent(depth)))
                .pr(px(10.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .text_size(px(13.0))
                .text_color(p::text())
                .hover(|style| style.bg(p::hover()))
                .on_click(cx.listener(move |shell, _event, _window, cx| {
                    shell.toggle_change_list_folder(scope, section, key.clone(), cx)
                }))
                .children(review_indent_guides(depth))
                .document_child(crate::icons::disclosure_chevron(
                    !collapsed,
                    REVIEW_CHEVRON_SIZE,
                    p::muted(),
                    crate::motion::Motion::new(150, crate::motion::ui_standard_ease),
                ))
                .document_child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .document_child(name.to_owned()),
                )
                // Every folder in the changed tree holds a change; the dot
                // marks it as part of the diff.
                .document_child(change_folder_dot()),
        )
    }

    pub(super) fn toggle_change_list_section(
        &mut self,
        scope: backend_protocol::GitScope,
        section: ChangeSection,
        cx: &mut Context<Self>,
    ) {
        self.source_control_lists
            .get_mut()
            .entry(scope)
            .or_default()
            .toggle_section(section);
        cx.notify();
    }

    pub(super) fn toggle_change_list_folder(
        &mut self,
        scope: backend_protocol::GitScope,
        section: ChangeSection,
        key: String,
        cx: &mut Context<Self>,
    ) {
        self.source_control_lists
            .get_mut()
            .entry(scope)
            .or_default()
            .toggle_folder(section, key);
        cx.notify();
    }

    pub(super) fn source_control_panel(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(scope) = self.active_review_scope(cx) else {
            return self.resource_empty_state(
                self.text(T::SourceControl),
                "No repository selected",
                "Open a project or session worktree to inspect changes.",
            );
        };
        let review = self.workspace_store.read(cx).reviews().shared_state(scope);
        if review.snapshot.repository_missing {
            return self.resource_empty_state(
                self.text(T::SourceControl),
                self.text(T::GitNotRepository),
                "Changes can only be tracked in a Git repository. Open a project backed by one to stage and commit work.",
            );
        }
        let loading = review.load_state == ReviewLoadState::Loading;
        let busy = review.active_operation.is_some();
        let tree_mode = self.source_control_tree_mode;
        let all_changes = self.review_scope_uses_all_changes(scope);
        let status = review.snapshot.status.as_ref();
        let branch = status
            .and_then(|status| status.current_branch.clone())
            .unwrap_or_else(|| self.text(T::RunStatusNoBranch).into());
        let target = review
            .snapshot
            .branch_status
            .as_ref()
            .and_then(|status| status.target_branch.clone())
            .or_else(|| review.snapshot.base_branch.clone())
            .or_else(|| {
                matches!(scope, backend_protocol::GitScope::Project(_)).then(|| "main".into())
            });
        let list = self
            .source_control_lists
            .borrow_mut()
            .entry(scope)
            .or_default()
            .view(&review, all_changes, tree_mode);
        let model = list.model.clone();
        let ahead = status.map(|status| status.commits_ahead).unwrap_or(0);
        let behind = status.map(|status| status.commits_behind).unwrap_or(0);
        let open_scope = scope;
        let refresh_scope = scope;
        let scope_all = all_changes;
        let conflict_files = review
            .snapshot
            .branch_status
            .as_ref()
            .map(|status| status.conflicted_files.clone())
            .unwrap_or_default();
        let commit_input = self.review_commit_inputs.get(&scope).cloned();
        let target_ahead = review
            .snapshot
            .branch_status
            .as_ref()
            .and_then(|status| status.commits_ahead)
            .unwrap_or(0);
        let target_behind = review
            .snapshot
            .branch_status
            .as_ref()
            .and_then(|status| status.commits_behind)
            .unwrap_or(0);
        let is_rebase_in_progress = review
            .snapshot
            .branch_status
            .as_ref()
            .is_some_and(|status| status.is_rebase_in_progress);
        let integration_blocked = !conflict_files.is_empty() || is_rebase_in_progress;
        let target_label = target.clone().unwrap_or_else(|| "base".into());
        let target_for_branch_row = target.clone();
        let is_rebasing = review.active_operation == Some(ReviewOperation::Rebase);
        let is_merging = review.active_operation == Some(ReviewOperation::Merge);
        let did_merge = self.merge_success_generations.contains_key(&scope);
        // Rebase only needs the branch to be behind; merge needs something to
        // land and replays a branch that is behind on its own before landing it.
        let can_rebase = target.is_some() && !integration_blocked && !busy && target_behind > 0;
        let has_changes_to_merge = review
            .snapshot
            .branch_status
            .as_ref()
            .and_then(|status| status.has_changes_to_merge);
        let has_work_to_land = merge_has_work(target_ahead, has_changes_to_merge);
        let can_merge = target.is_some() && !integration_blocked && !busy && has_work_to_land;
        let rebase_tooltip = rebase_hint(integration_blocked, target.as_deref(), target_behind);
        let merge_tooltip = merge_hint(
            integration_blocked,
            target.as_deref(),
            target_ahead,
            has_changes_to_merge,
            target_behind,
        );
        let rebase_target = target_label.clone();
        let rebase_old_target = target.clone();

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .document_child(
                div()
                    .id("review-toolbar-scroll")
                    .horizontal_scroll()
                    .h(px(44.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(8.0))
                    .gap(px(1.0))
                    .document_child(
                        self.accessible(
                            format!("review-open-all-{}", review_scope_key(scope)),
                            super::accessibility::painted::PaintedNode::button(
                                "Open All Changes",
                                move |shell, _window, cx| {
                                    shell.open_review_diff(open_scope, None, cx)
                                },
                            )
                            .state(crate::accessibility::NodeState {
                                disabled: model.diff_count == 0,
                                ..Default::default()
                            }),
                            div()
                                .id(SharedString::from(format!(
                                    "review-open-all-{}",
                                    review_scope_key(scope)
                                )))
                                .size(px(28.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(6.0))
                                .when(model.diff_count == 0, |button| button.opacity(0.4))
                                .when(model.diff_count > 0, |button| {
                                    button
                                        .cursor_pointer()
                                        .hover(|style| style.bg(p::hover()))
                                        .on_click(cx.listener(move |shell, _event, _window, cx| {
                                            shell.open_review_diff(open_scope, None, cx)
                                        }))
                                })
                                .document_child(icon("file-diff", 15.0, p::icon_fg())),
                        ),
                    )
                    .when(!all_changes, |toolbar| {
                        toolbar
                            .document_child(self.review_action_button(
                                scope,
                                ReviewActionButtonSpec {
                                    id: format!("review-stage-all-{}", review_scope_key(scope)),
                                    icon_name: "plus",
                                    tooltip: "Stage All",
                                    count: None,
                                    disabled: model.stage_all.is_none() || busy,
                                    action: model.stage_all.clone().unwrap_or_else(|| {
                                        Rc::new(ReviewAction::Stage(Vec::new()))
                                    }),
                                },
                                cx,
                            ))
                            .document_child(self.review_action_button(
                                scope,
                                ReviewActionButtonSpec {
                                    id: format!("review-unstage-all-{}", review_scope_key(scope)),
                                    icon_name: "minus",
                                    tooltip: "Unstage All",
                                    count: None,
                                    disabled: model.unstage_all.is_none() || busy,
                                    action: model.unstage_all.clone().unwrap_or_else(|| {
                                        Rc::new(ReviewAction::Unstage(Vec::new()))
                                    }),
                                },
                                cx,
                            ))
                    })
                    .document_child(self.review_action_button(
                        scope,
                        ReviewActionButtonSpec {
                            id: format!("review-push-{}", review_scope_key(scope)),
                            icon_name: "arrow-up",
                            tooltip: "Push",
                            count: Some(ahead),
                            disabled: busy,
                            action: Rc::new(ReviewAction::Push),
                        },
                        cx,
                    ))
                    .document_child(self.review_action_button(
                        scope,
                        ReviewActionButtonSpec {
                            id: format!("review-pull-{}", review_scope_key(scope)),
                            icon_name: "arrow-down",
                            tooltip: "Pull",
                            count: Some(behind),
                            disabled: busy,
                            action: Rc::new(ReviewAction::Pull),
                        },
                        cx,
                    ))
                    .document_child(
                        self.accessible(
                            format!("review-refresh-{}", review_scope_key(scope)),
                            super::accessibility::painted::PaintedNode::button(
                                self.text(T::SourceControlRefresh),
                                move |shell, _window, cx| {
                                    shell.refresh_pr(refresh_scope, cx);
                                    shell.api.request_review_refresh(
                                        refresh_scope,
                                        crate::review_state::RefreshTrigger::User,
                                    );
                                    cx.notify();
                                },
                            )
                            .state(crate::accessibility::NodeState {
                                disabled: loading,
                                busy: loading,
                                ..Default::default()
                            }),
                            div()
                                .id(SharedString::from(format!(
                                    "review-refresh-{}",
                                    review_scope_key(scope)
                                )))
                                .size(px(28.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(6.0))
                                .when(loading, |button| button.opacity(0.5))
                                .when(!loading, |button| {
                                    button
                                        .cursor_pointer()
                                        .hover(|style| style.bg(p::hover()))
                                        .on_click(cx.listener(
                                            move |_shell, _event, _window, cx| {
                                                // The shared bridge owns coalescing and
                                                // stale-generation rejection.
                                                _shell.refresh_pr(refresh_scope, cx);
                                                _shell.api.request_review_refresh(
                                                    refresh_scope,
                                                    crate::review_state::RefreshTrigger::User,
                                                );
                                                cx.notify();
                                            },
                                        ))
                                })
                                .document_child(if loading {
                                    crate::icons::spinner(15.0, p::icon_fg())
                                } else {
                                    icon("refresh-cw", 15.0, p::icon_fg()).into_any_element()
                                }),
                        ),
                    )
                    .document_child(div().flex_1())
                    .document_child(
                        self.accessible(
                            format!("review-view-mode-{}", review_scope_key(scope)),
                            super::accessibility::painted::PaintedNode::button(
                                if tree_mode {
                                    "View as List"
                                } else {
                                    "View as Tree"
                                },
                                |shell, _window, cx| shell.toggle_source_control_view_mode(cx),
                            ),
                            div()
                                .id(SharedString::from(format!(
                                    "review-view-mode-{}",
                                    review_scope_key(scope)
                                )))
                                .size(px(28.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .hover(|style| style.bg(p::hover()).text_color(p::text()))
                                .tooltip_text(
                                    cx,
                                    if tree_mode {
                                        "View as List"
                                    } else {
                                        "View as Tree"
                                    },
                                    ui_core::MOTION.tooltip_dense_delay,
                                )
                                .on_click(cx.listener(|shell, _event, _window, cx| {
                                    shell.toggle_source_control_view_mode(cx)
                                }))
                                .document_child(icon(
                                    if tree_mode { "list-tree" } else { "list" },
                                    15.0,
                                    p::icon_fg(),
                                )),
                        ),
                    ),
            )
            .document_child(
                div()
                    .px(px(10.0))
                    .pb(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .document_child(
                        div()
                            .flex()
                            .rounded(px(5.0))
                            .p(px(2.0))
                            .bg(p::hover())
                            .document_child(
                                self.accessible(
                                    format!("review-scope-{}-all", review_scope_key(scope)),
                                    super::accessibility::painted::PaintedNode::button(
                                        "All changes",
                                        move |shell, _window, cx| {
                                            shell.source_control_all_scopes.insert(scope, true);
                                            cx.notify();
                                        },
                                    )
                                    .state(
                                        crate::accessibility::NodeState {
                                            selected: scope_all,
                                            ..Default::default()
                                        },
                                    ),
                                    review_scope_toggle(scope, "all", "All changes", scope_all, cx),
                                ),
                            )
                            .document_child(
                                self.accessible(
                                    format!("review-scope-{}-working", review_scope_key(scope)),
                                    super::accessibility::painted::PaintedNode::button(
                                        "Uncommitted",
                                        move |shell, _window, cx| {
                                            shell.source_control_all_scopes.insert(scope, false);
                                            cx.notify();
                                        },
                                    )
                                    .state(
                                        crate::accessibility::NodeState {
                                            selected: !scope_all,
                                            ..Default::default()
                                        },
                                    ),
                                    review_scope_toggle(
                                        scope,
                                        "working",
                                        "Uncommitted",
                                        !scope_all,
                                        cx,
                                    ),
                                ),
                            ),
                    ),
            )
            .children(self.pull_request_panel(scope, cx))
            .document_child(self.review_branch_row(
                BranchRowModel {
                    scope,
                    branch: branch.clone(),
                    target: all_changes.then_some(target_for_branch_row).flatten(),
                    can_change_target: all_changes
                        && matches!(scope, backend_protocol::GitScope::Run(_))
                        && !busy,
                    additions: model.additions,
                    deletions: model.deletions,
                    files: model.diff_count,
                    behind: if all_changes { target_behind } else { 0 },
                },
                cx,
            ))
            .when(!conflict_files.is_empty(), |panel| {
                panel.document_child(
                    div()
                        .mx(px(9.0))
                        .mb(px(8.0))
                        .p(px(8.0))
                        .rounded(px(6.0))
                        .bg(p::error_bg())
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .text_size(px(11.0))
                        .text_color(p::error_text())
                        .document_child(icon("triangle-alert", 14.0, p::error_text()))
                        .document_child(div().flex_1().document_child(format!(
                            "{} conflicted file{}",
                            conflict_files.len(),
                            if conflict_files.len() == 1 { "" } else { "s" }
                        )))
                        .document_child(
                            self.accessible(
                                format!("review-abort-conflicts-{}", review_scope_key(scope)),
                                super::accessibility::painted::PaintedNode::button(
                                    "Abort",
                                    move |shell, _window, cx| {
                                        shell.request_review_action(
                                            scope,
                                            ReviewAction::AbortConflicts,
                                            cx,
                                        )
                                    },
                                ),
                                div()
                                    .id(SharedString::from(format!(
                                        "review-abort-conflicts-{}",
                                        review_scope_key(scope)
                                    )))
                                    .px(px(7.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(p::pressed()))
                                    .on_click(cx.listener(move |shell, _event, _window, cx| {
                                        shell.request_review_action(
                                            scope,
                                            ReviewAction::AbortConflicts,
                                            cx,
                                        )
                                    }))
                                    .document_child("Abort"),
                            ),
                        ),
                )
            })
            .when(!all_changes, |panel| {
                panel.when_some(commit_input, |panel, input| {
                    panel.document_child(self.commit_box(
                        CommitBoxModel {
                            scope,
                            input,
                            staged_count: model.staged_count,
                            busy,
                            has_conflicts: !conflict_files.is_empty(),
                            committing: review.active_operation == Some(ReviewOperation::Commit),
                        },
                        window,
                        cx,
                    ))
                })
            })
            .when_some(review.active_operation, |panel, operation| {
                panel.document_child(
                    div()
                        .px(px(12.0))
                        .pb(px(6.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(11.0))
                        .text_color(p::blue())
                        .document_child(crate::icons::spinner(12.0, p::blue()))
                        .document_child(operation.label()),
                )
            })
            .when_some(review.last_error.clone(), |panel, error| {
                panel.document_child(
                    div()
                        .mx(px(10.0))
                        .mb(px(6.0))
                        .p(px(7.0))
                        .rounded(px(5.0))
                        .bg(p::error_bg())
                        .text_size(px(10.5))
                        .line_height(px(15.0))
                        .text_color(p::error_text())
                        .document_child(error),
                )
            })
            .document_child(if all_changes && model.is_empty() && !loading {
                div()
                    .flex_1()
                    .min_h_0()
                    .p(px(8.0))
                    .document_child(
                        div()
                            .px(px(8.0))
                            .py(px(12.0))
                            .text_size(px(11.5))
                            .text_color(p::muted())
                            .document_child(
                                self.locale()
                                    .text(M::SourceControlUpToDate)
                                    .replace("{baseRef}", target.as_deref().unwrap_or("main")),
                            ),
                    )
                    .into_any_element()
            } else {
                self.change_list(scope, list, busy, cx)
            })
            .when(
                matches!(scope, backend_protocol::GitScope::Run(_)),
                |panel| {
                    panel.document_child(
                        div()
                            .flex_none()
                            .p(px(12.0))
                            .pt(px(4.0))
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .when(integration_blocked, |section| {
                                section.document_child(
                                    div()
                                        .rounded(px(6.0))
                                        .bg(p::alpha(0xf59e0b, 0.1))
                                        .px(px(10.0))
                                        .py(px(6.0))
                                        .text_size(px(11.5))
                                        .line_height(px(16.0))
                                        .text_color(p::warning())
                                        .document_child(if !conflict_files.is_empty() {
                                            format!(
                                                "Resolve {} conflicted {} to continue",
                                                conflict_files.len(),
                                                if conflict_files.len() == 1 {
                                                    "file"
                                                } else {
                                                    "files"
                                                }
                                            )
                                        } else {
                                            "Finish the in-progress rebase to continue".into()
                                        }),
                                )
                            })
                            .document_child(
                                self.accessible(
                                    format!("review-integrate-rebase-{}", review_scope_key(scope)),
                                    {
                                        let new_base_branch = rebase_target.clone();
                                        let old_base_branch = rebase_old_target.clone();
                                        super::accessibility::painted::PaintedNode::button(
                                            if is_rebasing {
                                                self.text(T::RebaseInProgressLabel).to_string()
                                            } else {
                                                format!("Rebase onto {target_label}")
                                            },
                                            move |shell, _window, cx| {
                                                shell.request_review_action(
                                                    scope,
                                                    ReviewAction::RebaseRun {
                                                        new_base_branch: new_base_branch.clone(),
                                                        old_base_branch: old_base_branch.clone(),
                                                    },
                                                    cx,
                                                )
                                            },
                                        )
                                        .state(
                                            crate::accessibility::NodeState {
                                                disabled: !can_rebase,
                                                busy: is_rebasing,
                                                ..Default::default()
                                            },
                                        )
                                    },
                                    div()
                                        .id(SharedString::from(format!(
                                            "review-integrate-rebase-{}",
                                            review_scope_key(scope)
                                        )))
                                        .h(px(32.0))
                                        .px(px(10.0))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.0))
                                        .rounded(px(6.0))
                                        .border_1()
                                        .border_color(p::card_border())
                                        .bg(p::hover())
                                        .text_size(px(12.0))
                                        .tooltip_text(
                                            cx,
                                            rebase_tooltip,
                                            ui_core::MOTION.tooltip_delay,
                                        )
                                        .when(!can_rebase, |button| button.opacity(0.4))
                                        .when(can_rebase, |button| {
                                            button
                                                .cursor_pointer()
                                                .hover(|style| style.bg(p::pressed()))
                                                .on_click(cx.listener(
                                                    move |shell, _event, _window, cx| {
                                                        shell.request_review_action(
                                                            scope,
                                                            ReviewAction::RebaseRun {
                                                                new_base_branch: rebase_target
                                                                    .clone(),
                                                                old_base_branch: rebase_old_target
                                                                    .clone(),
                                                            },
                                                            cx,
                                                        )
                                                    },
                                                ))
                                        })
                                        .document_child(if is_rebasing {
                                            self.text(T::RebaseInProgressLabel).into()
                                        } else {
                                            format!("Rebase onto {target_label}")
                                        })
                                        .when(target_behind > 0, |button| {
                                            button.document_child(
                                                div()
                                                    .rounded(px(3.0))
                                                    .bg(p::hover())
                                                    .px(px(6.0))
                                                    .py(px(2.0))
                                                    .text_size(px(10.0))
                                                    .text_color(p::muted())
                                                    .document_child(format!(
                                                        "{target_behind} behind"
                                                    )),
                                            )
                                        }),
                                ),
                            )
                            .document_child(
                                self.accessible(
                                    format!("review-integrate-merge-{}", review_scope_key(scope)),
                                    super::accessibility::painted::PaintedNode::button(
                                        if is_merging {
                                            self.text(T::DiffMergingLabel).to_string()
                                        } else if did_merge {
                                            self.text(T::DiffMergedLabel).to_string()
                                        } else {
                                            format!("Merge into {target_label}")
                                        },
                                        move |shell, _window, cx| {
                                            shell.request_review_action(
                                                scope,
                                                ReviewAction::MergeRun {
                                                    commit_message: None,
                                                },
                                                cx,
                                            )
                                        },
                                    )
                                    .state(
                                        crate::accessibility::NodeState {
                                            disabled: !can_merge,
                                            busy: is_merging,
                                            ..Default::default()
                                        },
                                    ),
                                    div()
                                        .id(SharedString::from(format!(
                                            "review-integrate-merge-{}",
                                            review_scope_key(scope)
                                        )))
                                        .h(px(32.0))
                                        .px(px(10.0))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.0))
                                        .rounded(px(6.0))
                                        .bg(p::blue())
                                        .text_size(px(12.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(p::primary_foreground())
                                        .tooltip_text(
                                            cx,
                                            merge_tooltip,
                                            ui_core::MOTION.tooltip_delay,
                                        )
                                        .when(!can_merge, |button| button.opacity(0.4))
                                        .when(can_merge, |button| {
                                            button
                                                .cursor_pointer()
                                                .hover(|style| style.opacity(0.9))
                                                .on_click(cx.listener(
                                                    move |shell, _event, _window, cx| {
                                                        shell.request_review_action(
                                                            scope,
                                                            ReviewAction::MergeRun {
                                                                commit_message: None,
                                                            },
                                                            cx,
                                                        )
                                                    },
                                                ))
                                        })
                                        .document_child(if is_merging {
                                            self.text(T::DiffMergingLabel).into()
                                        } else if did_merge {
                                            self.text(T::DiffMergedLabel).into()
                                        } else {
                                            format!("Merge into {target_label}")
                                        })
                                        .when(has_work_to_land, |button| {
                                            button.document_child(
                                                div()
                                                    .rounded(px(3.0))
                                                    .bg(p::alpha(0xffffff, 0.2))
                                                    .px(px(6.0))
                                                    .py(px(2.0))
                                                    .text_size(px(10.0))
                                                    .document_child(format!(
                                                        "{target_ahead} ahead"
                                                    )),
                                            )
                                        }),
                                ),
                            ),
                    )
                },
            )
            .into_any_element()
    }

    pub(super) fn file_tree_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(scope) = self.active_workspace_scope(cx) else {
            return self.resource_empty_state(
                self.text(T::FilesPanelTitle),
                "No workspace",
                "Open a project to browse its files.",
            );
        };
        const TOOLBAR_HEIGHT: f32 = 38.0;
        // A session names what the tree shows (its changes or the whole
        // worktree); a project has one tree, so it names the project.
        let leading: Vec<AnyElement> = match scope {
            backend_protocol::WorkspaceScope::Run(run_id) => {
                self.file_tree_scope_button(run_id, cx)
            }
            backend_protocol::WorkspaceScope::Project(project_id) => {
                let name = self
                    .sessions
                    .read(cx)
                    .backend_projects()
                    .iter()
                    .find(|project| project.id == project_id)
                    .map(|project| project.name.clone())
                    .unwrap_or_else(|| self.text(T::ProjectRoot).into());
                vec![div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .pl(px(4.0))
                    .text_size(px(12.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .document_child(icon("folder", 14.0, p::muted()))
                    .document_child(div().min_w_0().truncate().document_child(name))
                    .into_any_element()]
            }
        };
        let scope_menu = match scope {
            backend_protocol::WorkspaceScope::Run(run_id)
                if self.file_tree_scope_menu == Some(run_id) =>
            {
                Some(self.file_tree_scope_popover(run_id, TOOLBAR_HEIGHT + 2.0, cx))
            }
            _ => None,
        };
        let changed = self.changed_file_tree(scope);
        let state = self
            .workspace_store
            .read(cx)
            .trees()
            .get(&scope)
            .unwrap_or(&WorkspaceTreeState::NotLoaded);
        let import_progress =
            self.pending_workspace_file_operations
                .iter()
                .find_map(|(request_id, operation)| match operation {
                    WorkspaceFileOperation::ImportExternalFiles { files, .. } => Some((
                        self.workspace_store
                            .read(cx)
                            .file_operation_progress()
                            .get(request_id)
                            .cloned(),
                        files.len(),
                    )),
                    _ => None,
                });
        let toolbar = div()
            .h(px(TOOLBAR_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.0))
            .px(px(8.0))
            .border_b_1()
            .border_color(p::card_border())
            .children(leading)
            .document_child(div().min_w_0().flex_1())
            .when_some(import_progress, |bar, (progress, root_count)| {
                let label = progress.map_or_else(
                    || format!("Preparing {root_count}…"),
                    |progress| {
                        let current = progress
                            .current
                            .as_deref()
                            .and_then(|path| path.rsplit('/').next())
                            .unwrap_or_default();
                        if current.is_empty() {
                            format!("Importing {}/{}", progress.completed, progress.total)
                        } else {
                            format!(
                                "Importing {}/{} · {current}",
                                progress.completed, progress.total
                            )
                        }
                    },
                );
                bar.document_child(crate::icons::spinner(12.0, p::blue()))
                    .document_child(
                        div()
                            .max_w(px(150.0))
                            .truncate()
                            .text_size(px(10.5))
                            .text_color(p::muted())
                            .document_child(label),
                    )
            })
            .when_some(
                match scope {
                    backend_protocol::WorkspaceScope::Run(id) => Some(id),
                    _ => None,
                },
                |bar, run_id| {
                    bar.document_child(
                        div()
                            .id("file-tree-gallery")
                            .size(px(24.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .hover(|style| style.bg(p::hover()))
                            .tooltip_text(
                                cx,
                                self.text(T::WorktreeGalleryOpen),
                                ui_core::MOTION.tooltip_dense_delay,
                            )
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                shell.workspace.layout.open_tab(
                                    TabKind::Gallery {
                                        task_run_id: Some(run_id),
                                    },
                                    OpenTabOptions::default(),
                                );
                                shell.ensure_gallery_loaded(scope, false);
                                shell.persist_workspace_ui();
                                cx.notify();
                            }))
                            .document_child(icon("image", 14.0, p::muted())),
                    )
                },
            )
            .when_some(
                match scope {
                    backend_protocol::WorkspaceScope::Project(project_id) => Some(project_id),
                    backend_protocol::WorkspaceScope::Run(_) => None,
                },
                |bar, project_id| {
                    bar.document_child(
                        div()
                            .id("file-tree-new-file")
                            .size(px(24.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .hover(|style| style.bg(p::hover()))
                            .tooltip_text(
                                cx,
                                self.text(T::NewFile),
                                ui_core::MOTION.tooltip_dense_delay,
                            )
                            .on_click(cx.listener(move |shell, event: &ClickEvent, window, cx| {
                                if event.standard_click() {
                                    let scope =
                                        backend_protocol::WorkspaceScope::Project(project_id);
                                    let parent = shell.selected_workspace_parent(scope, cx);
                                    shell.file_tree_context_menu = Some(FileTreeContextMenu {
                                        mode: FileTreeMenuMode::NewFile,
                                        scope,
                                        relative_path: parent,
                                        is_directory: true,
                                        operation_paths: Vec::new(),
                                        position: window.mouse_position(),
                                    });
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            }))
                            .document_child(icon("plus", 14.0, p::muted())),
                    )
                    .document_child(
                        div()
                            .id("file-tree-new-folder")
                            .size(px(24.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .hover(|style| style.bg(p::hover()))
                            .tooltip_text(
                                cx,
                                self.text(T::NewFolder),
                                ui_core::MOTION.tooltip_dense_delay,
                            )
                            .on_click(cx.listener(move |shell, event: &ClickEvent, _window, cx| {
                                if event.standard_click() {
                                    let parent = shell.selected_workspace_parent(
                                        backend_protocol::WorkspaceScope::Project(project_id),
                                        cx,
                                    );
                                    shell.create_workspace_directory(project_id, &parent, cx);
                                }
                            }))
                            .document_child(icon("folder", 14.0, p::muted())),
                    )
                },
            )
            .document_child(
                div()
                    .id("file-tree-collapse-all")
                    .size(px(24.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .hover(|style| style.bg(p::hover()))
                    .tooltip_text(
                        cx,
                        self.text(T::CollapseAll),
                        ui_core::MOTION.tooltip_dense_delay,
                    )
                    .on_click(cx.listener(move |shell, event: &ClickEvent, _window, cx| {
                        if event.standard_click() {
                            shell.file_tree_expanded.remove(&scope);
                            if let Some(state) = shell.file_tree_list_states.borrow().get(&scope) {
                                state.reset(shell.file_tree_rows(scope, cx).len());
                            }
                            shell.persist_file_tree_expansion(scope, cx);
                            cx.notify();
                        }
                    }))
                    .document_child(icon("chevrons-down-up", 13.0, p::muted())),
            )
            .document_child(
                div()
                    .id("file-tree-refresh")
                    .size(px(24.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .hover(|style| style.bg(p::hover()))
                    .tooltip_text(
                        cx,
                        self.text(T::FileRefresh),
                        ui_core::MOTION.tooltip_dense_delay,
                    )
                    .on_click(cx.listener(move |shell, event: &ClickEvent, _window, cx| {
                        if event.standard_click() {
                            shell.api.request_workspace_tree(scope, None, true);
                            cx.notify();
                        }
                    }))
                    .document_child(icon("refresh-cw", 13.0, p::muted())),
            );

        let body = match (changed.is_some(), state) {
            (false, WorkspaceTreeState::NotLoaded | WorkspaceTreeState::Loading) => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(7.0))
                .text_size(px(11.5))
                .text_color(p::muted())
                .document_child(crate::icons::spinner(14.0, p::muted()))
                .document_child(self.text(T::FilesLoading))
                .into_any_element(),
            (false, WorkspaceTreeState::Failed(error)) => div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .px(px(18.0))
                .text_center()
                .text_size(px(11.5))
                .text_color(p::muted())
                .document_child(self.text(T::FilesLoadError))
                .document_child(div().text_size(px(10.5)).document_child(error.clone()))
                .document_child(
                    div()
                        .id("file-tree-retry")
                        .rounded(px(5.0))
                        .border_1()
                        .border_color(p::card_border())
                        .px(px(8.0))
                        .py(px(5.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(p::hover()))
                        .on_click(cx.listener(move |shell, _event, _window, cx| {
                            shell.api.request_workspace_tree(scope, None, true);
                            cx.notify();
                        }))
                        .document_child(self.text(T::UploadsRetryButton)),
                )
                .into_any_element(),
            (_, WorkspaceTreeState::Ready(_)) | (true, _) => {
                let rows = self.file_tree_rows(scope, cx);
                self.file_tree_reveals
                    .borrow_mut()
                    .entry(scope)
                    .or_default()
                    .sync(
                        self.file_tree_expanded
                            .get(&scope)
                            .into_iter()
                            .flatten()
                            .cloned(),
                        ShellHost::now(cx),
                        false,
                    );
                if rows.is_empty() {
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.5))
                        .text_color(p::muted())
                        .document_child(if matches!(scope, backend_protocol::WorkspaceScope::Run(id) if !self.file_tree_run_all.contains(&id)) { self.text(T::SessionNoChanges) } else { self.text(T::NoFilesFound) })
                        .into_any_element()
                } else {
                    let list_state = self.file_tree_list_state(scope, rows.len());
                    let shell = cx.weak_entity();
                    div()
                        .id("file-tree-scroll")
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .document_child(
                            list(list_state.clone(), move |index, _window, cx| {
                                let row = rows[index].clone();
                                shell
                                    .update(cx, |shell, cx| shell.file_tree_row(scope, row, cx))
                                    .unwrap_or_else(|_| div().into_any_element())
                            })
                            .size_full()
                            .px(px(4.0)),
                        )
                        .document_child(
                            super::render::list_scrollbar("file-tree-scrollbar", list_state)
                                .auto_hide(Duration::from_millis(600)),
                        )
                        .into_any_element()
                }
            }
        };
        div()
            .id("file-tree-panel")
            .track_focus(&self.file_tree_focus)
            .font(p::workspace_font())
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .when_some(
                match scope {
                    backend_protocol::WorkspaceScope::Project(project_id) => Some(project_id),
                    backend_protocol::WorkspaceScope::Run(_) => None,
                },
                |panel, project_id| {
                    panel
                        .drag_over::<ExternalPaths>(|style, _paths, _window, _cx| {
                            style.bg(p::primary_alpha(0.035))
                        })
                        .on_drop(
                            cx.listener(move |shell, paths: &ExternalPaths, _window, cx| {
                                cx.stop_propagation();
                                shell.import_external_files(project_id, "", paths.paths(), cx);
                            }),
                        )
                },
            )
            .document_child(toolbar)
            .document_child(
                div()
                    .id("file-tree-body")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .on_click(cx.listener(move |shell, event: &ClickEvent, window, cx| {
                        if event.standard_click() {
                            shell.file_tree_focus.focus(window, cx);
                            shell.file_tree_selected = None;
                            shell.file_tree_keyboard_focus = None;
                            shell.file_tree_selected_paths.remove(&scope);
                            shell.file_tree_selection_anchor = None;
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |shell, event: &MouseDownEvent, _, cx| {
                            shell.file_tree_context_menu = Some(FileTreeContextMenu {
                                mode: FileTreeMenuMode::Entries,
                                scope,
                                relative_path: String::new(),
                                is_directory: true,
                                operation_paths: Vec::new(),
                                position: event.position,
                            });
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .on_drop(cx.listener(move |shell, drag: &FileTreeDrag, window, cx| {
                        cx.stop_propagation();
                        if scope == drag.scope {
                            shell.drop_workspace_entry(drag, "", true, window.modifiers().alt, cx);
                        }
                    }))
                    .document_child(body),
            )
            .children(scope_menu)
            .into_any_element()
    }

    pub(super) fn file_tree_row(
        &self,
        scope: backend_protocol::WorkspaceScope,
        row: VisibleFileRow,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self
            .file_tree_selected_paths
            .get(&scope)
            .is_some_and(|paths| paths.iter().any(|path| path == &row.relative_path));
        let action_path = row.relative_path.clone();
        let mut tooltip = crate::files_state::file_tree_tooltip(
            &row,
            self.locale(),
            self.utc_now().timestamp_millis(),
        );
        let rename = self
            .pending_file_rename
            .as_ref()
            .filter(|pending| {
                scope == backend_protocol::WorkspaceScope::Project(pending.project_id)
                    && pending.old_relative_path == row.relative_path
            })
            .cloned();
        if let Some(error) = rename.as_ref().and_then(|pending| pending.error.as_ref()) {
            tooltip.clone_from(error);
        }
        let is_directory = row.is_directory;
        let decoration = self.file_tree_decoration(scope, &row.relative_path, is_directory, cx);
        let decoration_presentation = decoration.map(file_tree_decoration_presentation);
        let name_color = decoration_presentation
            .filter(|_| !is_directory)
            .map_or_else(p::text, |(_, color)| color);
        let context_path = row.relative_path.clone();
        let drop_path = row.relative_path.clone();
        let hover_path = row.relative_path.clone();
        let external_drop_target = if is_directory {
            row.relative_path.clone()
        } else if Path::new(&row.relative_path).is_absolute() {
            Path::new(&row.relative_path)
                .parent()
                .unwrap_or_else(|| Path::new("/"))
                .to_string_lossy()
                .into_owned()
        } else {
            parent_relative_path(&row.relative_path).to_string()
        };
        let mut selected_paths = self
            .file_tree_selected_paths
            .get(&scope)
            .cloned()
            .unwrap_or_default();
        selected_paths.retain(|path| {
            !path.is_empty()
                && match scope {
                    backend_protocol::WorkspaceScope::Project(id) => !self
                        .file_tree_attached_roots
                        .get(&id)
                        .into_iter()
                        .flatten()
                        .any(|root| root.absolute_path == *path),
                    _ => true,
                }
        });
        let changed_tree = self.changed_file_tree(scope);
        let entries = crate::files_state::file_tree_drag_paths(&selected_paths, &row.relative_path)
            .into_iter()
            .map(|path| {
                let directory = self
                    .workspace_store
                    .read(cx)
                    .trees()
                    .get(&scope)
                    .and_then(|state| match state {
                        WorkspaceTreeState::Ready(tree) => tree.node(&path),
                        _ => None,
                    })
                    .or_else(|| changed_tree.as_ref().and_then(|tree| tree.node(&path)))
                    .is_some_and(|node| node.is_directory());
                (path, directory)
            })
            .collect::<Vec<_>>();
        let name = if entries.len() > 1 {
            self.locale()
                .text(M::FileTreeItems)
                .replace("{count}", &entries.len().to_string())
        } else {
            row.display_name.clone()
        };
        let is_root = row.relative_path.is_empty()
            || match scope {
                backend_protocol::WorkspaceScope::Project(id) => self
                    .file_tree_attached_roots
                    .get(&id)
                    .into_iter()
                    .flatten()
                    .any(|root| root.absolute_path == row.relative_path),
                _ => false,
            };
        let drag = FileTreeDrag {
            reference_only: matches!(scope, backend_protocol::WorkspaceScope::Run(_))
                || Path::new(&row.relative_path).is_absolute(),
            scope,
            relative_path: row.relative_path.clone(),
            name,
            is_directory,
            entries,
            position: Point::default(),
        };
        let started = self
            .file_tree_reveals
            .borrow()
            .get(&scope)
            .and_then(|tracker| {
                tracker.latest(|path| row.relative_path.starts_with(&format!("{path}/")))
            });
        use crate::motion::RevealExt as _;
        let node_key = format!("file-tree-row-{scope:?}-{}", row.relative_path);
        let node = {
            let path = row.relative_path.clone();
            super::accessibility::painted::PaintedNode::pressable(
                accesskit::Role::TreeItem,
                row.display_name.clone(),
                move |shell, _window, cx| {
                    shell.select_file_tree_pointer(scope, path.clone(), false, false, false, cx);
                    if is_directory {
                        shell.toggle_file_tree_directory(scope, path.clone(), cx)
                    } else {
                        shell.open_workspace_file(scope, path.clone(), cx)
                    }
                },
            )
            .state(crate::accessibility::NodeState {
                selected,
                expanded: is_directory.then_some(row.is_expanded),
                busy: row.is_loading,
                ..Default::default()
            })
        };
        let element = tree_row_base(
            SharedString::from(format!(
                "file-tree-row-{}",
                stable_text_hash(&row.relative_path)
            )),
            review_tree_indent(row.depth),
            selected,
        )
        // A list item is as wide as its content unless told otherwise; the
        // list's own padding keeps the row off the panel edges.
        .w_full()
        .gap(px(7.0))
        .text_size(px(13.0))
        .children(review_indent_guides(row.depth))
        .on_drag_move::<FileTreeDrag>(cx.listener(
            move |shell, event: &gpui::DragMoveEvent<FileTreeDrag>, _, cx| {
                if is_directory {
                    shell.hover_file_tree_directory(
                        scope,
                        &hover_path,
                        event.bounds.contains(&event.event.position),
                        cx,
                    );
                }
            },
        ))
        .relative()
        .when(
            self.file_tree_keyboard_focus
                .as_ref()
                .is_some_and(|(focused_scope, path)| {
                    *focused_scope == scope && path == &row.relative_path
                }),
            |item| {
                item.child(
                    div()
                        .absolute()
                        .inset_0()
                        .border_1()
                        .border_color(p::primary_alpha(0.6))
                        .rounded(px(4.0)),
                )
            },
        )
        .when_some((!is_root).then_some(drag), |item, drag| {
            let drag_over_path = drop_path.clone();
            item.on_drag(drag, |drag: &FileTreeDrag, position, _window, cx| {
                let mut preview = drag.clone();
                preview.position = position;
                cx.new(|_| preview)
            })
            .drag_over::<FileTreeDrag>(move |style, drag, _window, _cx| {
                let invalid = drag.reference_only
                    || Path::new(&drag_over_path).is_absolute()
                    || drag.scope != scope
                    || drag.relative_path == drag_over_path
                    || (drag.is_directory
                        && drag_over_path
                            .strip_prefix(&drag.relative_path)
                            .is_some_and(|suffix| suffix.starts_with('/')));
                if invalid {
                    style
                } else {
                    style.bg(p::primary_alpha(0.12)).text_color(p::text())
                }
            })
            .on_drop(cx.listener(move |shell, drag: &FileTreeDrag, window, cx| {
                cx.stop_propagation();
                if drag.scope != scope {
                    return;
                }
                shell.drop_workspace_entry(
                    drag,
                    &drop_path,
                    is_directory,
                    window.modifiers().alt,
                    cx,
                );
            }))
        })
        .when_some(
            match scope {
                backend_protocol::WorkspaceScope::Project(project_id) => Some(project_id),
                backend_protocol::WorkspaceScope::Run(_) => None,
            },
            |item, project_id| {
                item.drag_over::<ExternalPaths>(|style, _paths, _window, _cx| {
                    style.bg(p::primary_alpha(0.12)).text_color(p::text())
                })
                .on_drop(cx.listener(
                    move |shell, paths: &ExternalPaths, _window, cx| {
                        cx.stop_propagation();
                        if Path::new(&external_drop_target).is_absolute() {
                            shell.show_toast(
                                shell.locale().text(M::FileTreeCrossRootMove).into(),
                                true,
                                cx,
                            );
                            return;
                        }
                        shell.import_external_files(
                            project_id,
                            &external_drop_target,
                            paths.paths(),
                            cx,
                        );
                    },
                ))
            },
        )
        .tooltip_text(cx, tooltip, ui_core::MOTION.tooltip_delay)
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |shell, event: &MouseDownEvent, window, cx| {
                shell.file_tree_focus.focus(window, cx);
                let operation_paths = if is_root {
                    Vec::new()
                } else {
                    shell.select_file_tree_context_target(scope, context_path.clone())
                };
                shell.file_tree_context_menu = Some(FileTreeContextMenu {
                    mode: FileTreeMenuMode::Entries,
                    scope,
                    relative_path: context_path.clone(),
                    is_directory,
                    operation_paths,
                    position: event.position,
                });
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .on_click(cx.listener(move |shell, event: &ClickEvent, window, cx| {
            if !event.standard_click() {
                return;
            }
            shell.file_tree_focus.focus(window, cx);
            let modifiers = event.modifiers();
            shell.select_file_tree_pointer(
                scope,
                action_path.clone(),
                modifiers.shift,
                modifiers.alt,
                modifiers.secondary(cx),
                cx,
            );
            cx.stop_propagation();
            match crate::files_state::file_tree_pointer_action(
                is_directory,
                modifiers.shift,
                modifiers.alt,
                modifiers.secondary(cx),
            ) {
                crate::files_state::FileTreePointerAction::SelectOnly => {}
                crate::files_state::FileTreePointerAction::ToggleDirectory => {
                    shell.toggle_file_tree_directory(scope, action_path.clone(), cx)
                }
                crate::files_state::FileTreePointerAction::OpenFile => {
                    shell.open_workspace_file(scope, action_path.clone(), cx)
                }
            }
        }))
        // Same leading glyphs as the Source Control tree: a folder's chevron
        // and a file's type icon share the column at the row's indent.
        .document_child(if !is_directory {
            crate::file_type_icons::render(&row.relative_path, 15.0, p::text(), p::muted())
                .into_any_element()
        } else if row.is_loading {
            crate::icons::spinner(REVIEW_CHEVRON_SIZE, p::muted())
        } else {
            crate::icons::disclosure_chevron(
                row.is_expanded,
                REVIEW_CHEVRON_SIZE,
                p::muted(),
                crate::motion::Motion::new(150, crate::motion::ui_standard_ease),
            )
            .into_any_element()
        })
        .document_child(if let Some(pending) = rename {
            input_chrome(&pending.input, cx)
                .id("file-tree-inline-rename")
                .min_w_0()
                .flex_1()
                .border_1()
                .border_color(if pending.error.is_some() {
                    p::error_text()
                } else {
                    p::blue()
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .document_child(pending.input)
                .into_any_element()
        } else {
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_color(name_color)
                .document_child(row.display_name)
                .into_any_element()
        })
        .when_some(decoration_presentation, |item, (label, color)| {
            item.document_child(if is_directory {
                // A folder only says that it holds a change, as in Source Control.
                change_folder_dot().into_any_element()
            } else {
                div()
                    .flex_none()
                    .w(px(12.0))
                    .text_center()
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(color)
                    .document_child(label)
                    .into_any_element()
            })
        })
        .reveal_at(started, 3.0, Duration::from_millis(280));
        self.accessible(node_key, node, element)
    }

    /// The search box's suggestion list: section titles, operators,
    /// folders for `path:`, and the search history.
    fn file_search_suggestion_list(
        &self,
        suggestions: Vec<SearchSuggestion>,
        selected: Option<usize>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        use crate::search_suggestions::SearchOperator;

        let rows = suggestions
            .into_iter()
            .enumerate()
            .map(|(index, suggestion)| {
                let row = div()
                    .id(SharedString::from(format!(
                        "file-search-suggestion-{index}"
                    )))
                    .h(px(27.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(11.5));
                let title = |label: &'static str| {
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(10.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p::muted())
                        .document_child(label)
                };
                let content = match suggestion {
                    SearchSuggestion::OptionsHeader => {
                        return row
                            .document_child(title(self.text(T::WorkspaceSearchOptions)))
                            .into_any_element();
                    }
                    SearchSuggestion::HistoryHeader => {
                        return row
                            .document_child(title(self.text(T::WorkspaceSearchHistory)))
                            .document_child(
                                div()
                                    .id("clear-file-search-history")
                                    .size(px(20.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(p::hover()))
                                    .tooltip_text(
                                        cx,
                                        self.text(T::WorkspaceSearchClearHistory),
                                        ui_core::MOTION.tooltip_dense_delay,
                                    )
                                    .on_click(cx.listener(|shell, _event, _window, cx| {
                                        shell.clear_file_search_history();
                                        cx.notify();
                                    }))
                                    .document_child(icon("x", 11.0, p::muted())),
                            )
                            .into_any_element();
                    }
                    SearchSuggestion::Operator(operator) => {
                        let detail = match operator {
                            SearchOperator::Path => T::WorkspaceSearchPathOperator,
                            SearchOperator::File => T::WorkspaceSearchFileOperator,
                            SearchOperator::Tag => T::WorkspaceSearchTagOperator,
                            SearchOperator::Line => T::WorkspaceSearchLineOperator,
                        };
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .document_child(div().flex_none().document_child(operator.name()))
                            .document_child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(p::muted())
                                    .document_child(self.text(detail)),
                            )
                    }
                    SearchSuggestion::Folder(text) | SearchSuggestion::History(text) => {
                        div().min_w_0().flex_1().truncate().document_child(text)
                    }
                };
                row.cursor_pointer()
                    .when(selected == Some(index), |row| {
                        row.bg(p::primary_alpha(0.15))
                    })
                    .on_mouse_move(cx.listener(
                        move |shell, _event: &MouseMoveEvent, _window, cx| {
                            if shell.file_search_selected_suggestion != Some(index) {
                                shell.file_search_selected_suggestion = Some(index);
                                cx.notify();
                            }
                        },
                    ))
                    .on_click(cx.listener(move |shell, _event, window, cx| {
                        shell.choose_file_search_suggestion(index, window, cx);
                    }))
                    .document_child(content)
                    .into_any_element()
            });
        div()
            .absolute()
            .top(px(42.0))
            .left(px(8.0))
            .right(px(8.0))
            .occlude()
            .rounded(px(6.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .shadow_md()
            .document_child(
                div()
                    .id("file-search-suggestion-list")
                    .track_scroll(&self.file_search_suggestion_scroll)
                    .max_h(px(320.0))
                    .overflow_y_scroll()
                    .py(px(4.0))
                    .children(rows),
            )
    }

    pub(super) fn search_panel(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(project_id) = self.active_server_project_id() else {
            return self.resource_empty_state(
                self.text(T::OpenCommandPalette),
                "No workspace",
                "Open a project to search its files.",
            );
        };
        let query = self.file_search_input.read(cx).content().to_string();
        let state = self
            .workspace_store
            .read(cx)
            .project_searches()
            .get(&project_id)
            .cloned()
            .unwrap_or(ProjectSearchState::Idle);
        let input_focused = self
            .file_search_input
            .read(cx)
            .focus_handle()
            .is_focused(window);
        let suggestions = if input_focused {
            self.file_search_suggestions(&query, cx)
        } else {
            Vec::new()
        };
        let selected_suggestion = crate::search_suggestions::effective_selection(
            &suggestions,
            self.file_search_selected_suggestion,
        );

        let input = input_chrome(&self.file_search_input, cx)
            .relative()
            .mx(px(8.0))
            .mt(px(8.0))
            .h(px(34.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.0))
            .rounded(px(5.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .pl(px(8.0))
            .pr(px(4.0))
            .document_child(icon("search", 14.0, p::muted()))
            .document_child(
                div()
                    .min_w_0()
                    .flex_1()
                    .document_child(self.file_search_input.clone()),
            )
            .when(!query.is_empty(), |bar| {
                bar.document_child(
                    div()
                        .id("clear-file-search")
                        .size(px(24.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(p::hover()))
                        .on_click(cx.listener(|shell, _event, window, cx| {
                            shell.set_file_search_query(String::new(), window, cx);
                        }))
                        .document_child(icon("x", 12.0, p::muted())),
                )
            })
            .document_child(
                div()
                    .id("file-search-match-case")
                    .size(px(24.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .font_family(p::MONO_FONT)
                    .text_size(px(10.5))
                    .text_color(if self.file_search_match_case {
                        p::text()
                    } else {
                        p::muted()
                    })
                    .when(self.file_search_match_case, |button| {
                        button.bg(p::primary_alpha(0.2))
                    })
                    .hover(|style| style.bg(p::hover()))
                    .on_click(cx.listener(|shell, _event, _window, cx| {
                        shell.file_search_match_case = !shell.file_search_match_case;
                        shell.rerun_file_search(cx);
                    }))
                    .document_child("Aa"),
            );

        let input_region = div().relative().flex_none().document_child(input).when(
            !suggestions.is_empty(),
            |region| {
                region.document_child(
                    deferred(self.file_search_suggestion_list(
                        suggestions,
                        selected_suggestion,
                        cx,
                    ))
                    .with_priority(1),
                )
            },
        );

        let mut panel = div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .document_child(input_region);

        match state {
            ProjectSearchState::Idle => {
                panel = panel.document_child(search_hint("Type to search.", false));
            }
            ProjectSearchState::Loading { .. } => {
                panel = panel.document_child(search_hint("Searching…", true));
            }
            ProjectSearchState::Failed { error, .. } => {
                panel = panel.document_child(
                    div()
                        .px(px(12.0))
                        .py(px(12.0))
                        .text_center()
                        .text_size(px(11.5))
                        .text_color(p::error_text())
                        .document_child(error),
                );
            }
            ProjectSearchState::Ready { response, .. } if response.results.is_empty() => {
                panel = panel.document_child(search_hint("No matches found.", false));
            }
            ProjectSearchState::Ready {
                response,
                query: matched_query,
                ..
            } => {
                let result_count = response.results.len();
                let group_paths = response
                    .results
                    .iter()
                    .filter(|result| !result.line_matches.is_empty())
                    .map(|result| result.path.clone())
                    .collect::<Vec<_>>();
                let has_groups = !group_paths.is_empty();
                let collapse_label = if self.file_search_collapsed.is_empty() {
                    self.text(T::CollapseAll)
                } else {
                    "Expand all"
                };
                let summary = format!(
                    "{}{} {} · {} {}{}",
                    response.total_files,
                    if response.truncated { "+" } else { "" },
                    if response.total_files == 1 {
                        "file"
                    } else {
                        "files"
                    },
                    response.total_line_matches,
                    if response.total_line_matches == 1 {
                        "match"
                    } else {
                        "matches"
                    },
                    if response.truncated {
                        format!(" · top {result_count}")
                    } else {
                        String::new()
                    }
                );
                let mut rows = Vec::with_capacity(response.results.len());
                for result in response.results {
                    rows.push(self.search_result_group(project_id, result, &matched_query, cx));
                }
                panel = panel
                    .document_child(
                        div()
                            .h(px(30.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .px(px(10.0))
                            .text_size(px(10.5))
                            .text_color(p::muted())
                            .document_child(
                                div().min_w_0().flex_1().truncate().document_child(summary),
                            )
                            .when(has_groups, |header| {
                                header.document_child(
                                    div()
                                        .id("file-search-collapse-all")
                                        .rounded(px(4.0))
                                        .px(px(5.0))
                                        .py(px(3.0))
                                        .cursor_pointer()
                                        .hover(|style| style.bg(p::hover()).text_color(p::text()))
                                        .on_click(cx.listener(move |shell, _event, _window, cx| {
                                            if shell.file_search_collapsed.is_empty() {
                                                shell
                                                    .file_search_collapsed
                                                    .extend(group_paths.iter().cloned());
                                            } else {
                                                shell.file_search_collapsed.clear();
                                            }
                                            cx.notify();
                                        }))
                                        .document_child(collapse_label),
                                )
                            })
                            .document_child(
                                div()
                                    .relative()
                                    .document_child(
                                        div()
                                            .id("file-search-sort")
                                            .max_w(px(122.0))
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .rounded(px(4.0))
                                            .px(px(5.0))
                                            .py(px(3.0))
                                            .cursor_pointer()
                                            .hover(|style| {
                                                style.bg(p::hover()).text_color(p::text())
                                            })
                                            .on_click(cx.listener(|shell, _event, _window, cx| {
                                                shell.file_search_sort_menu_open =
                                                    !shell.file_search_sort_menu_open;
                                                cx.notify();
                                            }))
                                            .document_child(icon("arrow-down-up", 11.0, p::muted()))
                                            .document_child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .document_child(self.file_search_sort.label()),
                                            ),
                                    )
                                    .children(self.surfaces.render(
                                        "file-search-sort",
                                        self.file_search_sort_menu_open.then_some(()),
                                        POPUP_DURATION,
                                        |()| {
                                            let options =
                                                SearchSort::ALL.into_iter().map(|option| {
                                                    let selected = option == self.file_search_sort;
                                                    sort_menu_row(option, selected, cx)
                                                });

                                            div()
                                                .id("file-search-sort-options")
                                                .absolute()
                                                .top(px(24.0))
                                                .right_0()
                                                .w(px(178.0))
                                                .rounded(px(6.0))
                                                .border_1()
                                                .border_color(p::card_border())
                                                .bg(p::card_bg())
                                                .shadow_md()
                                                .p(px(4.0))
                                                .children(options)
                                                .popup_motion(PopupSide::Bottom)
                                        },
                                    )),
                            ),
                    )
                    .document_child(
                        div()
                            .id("file-search-results")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .py(px(4.0))
                            .children(rows),
                    );
            }
        }
        panel.into_any_element()
    }

    pub(super) fn search_result_group(
        &self,
        project_id: backend_protocol::ProjectId,
        result: backend_protocol::ProjectSearchResult,
        matched_query: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let basename = result
            .path
            .rsplit('/')
            .next()
            .unwrap_or(&result.path)
            .to_string();
        let needles = crate::files_state::search_name_needles(matched_query);
        let name_ranges = crate::files_state::search_name_ranges(&basename, &needles);
        let path_ranges = crate::files_state::search_name_ranges(&result.path, &needles);
        if result.line_matches.is_empty() {
            let path = result.path.clone();
            return div()
                .id(SharedString::from(format!(
                    "search-result-{}",
                    stable_text_hash(&path)
                )))
                .min_h(px(38.0))
                .flex()
                .items_start()
                .gap(px(7.0))
                .px(px(10.0))
                .py(px(4.0))
                .cursor_pointer()
                .hover(|style| style.bg(p::hover()))
                .on_click(cx.listener(move |shell, _event, _window, cx| {
                    shell.open_project_search_result(project_id, path.clone(), None, cx)
                }))
                .document_child(icon("file-text", 13.0, p::muted()))
                .document_child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .document_child(
                            div()
                                .truncate()
                                .text_size(px(11.5))
                                .document_child(search_highlighted_text(&basename, &name_ranges)),
                        )
                        .document_child(
                            div()
                                .truncate()
                                .text_size(px(9.5))
                                .text_color(p::muted())
                                .document_child(search_highlighted_text(
                                    &result.path,
                                    &path_ranges,
                                )),
                        ),
                )
                .into_any_element();
        }
        let collapsed = self.file_search_collapsed.contains(&result.path);
        let toggle_path = result.path.clone();
        let display_path = result.path.clone();
        let group_id_path = result.path.clone();
        let match_path = result.path.clone();
        let count = result.line_matches.len();
        let match_rows = result
            .line_matches
            .into_iter()
            .map(|line| {
                let path = match_path.clone();
                let line_number = line.line_number as usize;
                div()
                    .id(SharedString::from(format!(
                        "search-line-{}-{line_number}",
                        stable_text_hash(&path)
                    )))
                    .h(px(23.0))
                    .pl(px(34.0))
                    .pr(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .cursor_pointer()
                    .hover(|style| style.bg(p::hover()))
                    .on_click(cx.listener(move |shell, _event, _window, cx| {
                        shell.open_project_search_result(
                            project_id,
                            path.clone(),
                            Some(line_number),
                            cx,
                        )
                    }))
                    .document_child(
                        div()
                            .w(px(30.0))
                            .flex_none()
                            .text_right()
                            .text_size(px(9.5))
                            .text_color(p::muted())
                            .document_child(line_number.to_string()),
                    )
                    .document_child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .font_family(p::MONO_FONT)
                            .text_size(px(10.5))
                            .text_color(p::muted())
                            .document_child(search_highlighted_text(
                                &line.line_content,
                                &line.ranges,
                            )),
                    )
            })
            .collect::<Vec<_>>();
        div()
            .mb(px(3.0))
            .document_child(
                div()
                    .id(SharedString::from(format!(
                        "search-group-{}",
                        stable_text_hash(&group_id_path)
                    )))
                    .h(px(27.0))
                    .px(px(7.0))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .hover(|style| style.bg(p::hover()))
                    .on_click(cx.listener(move |shell, _event, _window, cx| {
                        if !shell.file_search_collapsed.insert(toggle_path.clone()) {
                            shell.file_search_collapsed.remove(&toggle_path);
                        }
                        cx.notify();
                    }))
                    .document_child(crate::icons::disclosure_chevron(
                        !collapsed,
                        13.0,
                        p::muted(),
                        crate::motion::Motion::new(150, crate::motion::ui_standard_ease),
                    ))
                    .document_child(icon("file-text", 13.0, p::muted()))
                    .document_child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .document_child(basename),
                    )
                    .document_child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(9.5))
                            .text_color(p::muted())
                            .document_child(display_path),
                    )
                    .document_child(
                        div()
                            .rounded_full()
                            .bg(p::hover())
                            .px(px(5.0))
                            .text_size(px(9.5))
                            .text_color(p::muted())
                            .document_child(count.to_string()),
                    ),
            )
            .when(!collapsed, |group| group.children(match_rows))
            .into_any_element()
    }

    pub(super) fn right_panel_content(
        &self,
        panel: RightDockPanel,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let content = match panel {
            RightDockPanel::FileTree => {
                let panel = self.file_tree_panel(cx);
                self.accessible_scope(FILE_TREE_ACCESSIBILITY_SCOPE, panel, cx)
            }
            RightDockPanel::Search => self.search_panel(window, cx),
            RightDockPanel::SourceControl => {
                let panel = self.source_control_panel(window, cx);
                self.accessible_scope(SOURCE_CONTROL_ACCESSIBILITY_SCOPE, panel, cx)
            }
        };
        let view = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .document_child(content);
        if crate::motion::reduced_motion() {
            return view.into_any_element();
        }
        // Switching panels fades the incoming view up from transparent, keyed on
        // the panel so each switch replays it. Opacity only, so nothing shifts.
        view.with_animation(
            ("right-panel-view", panel as usize),
            Animation::new(Duration::from_millis(ui_core::MOTION.view_fade))
                .with_easing(framer_ease_out),
            |view, progress| view.opacity(progress),
        )
        .into_any_element()
    }

    pub(super) fn resource_empty_state(
        &self,
        eyebrow: &str,
        title: &str,
        detail: &str,
    ) -> AnyElement {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .px(px(24.0))
            .document_child(
                // Definite width: without it the copy is measured at its
                // max-content size and runs off the side of a narrow dock
                // instead of wrapping.
                div()
                    .w_full()
                    .max_w(px(360.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(7.0))
                    .document_child(
                        div()
                            .text_size(px(10.0))
                            .text_color(p::muted())
                            .document_child(eyebrow.to_uppercase()),
                    )
                    .document_child(
                        div()
                            .text_center()
                            .text_size(px(13.0))
                            .document_child(title.to_string()),
                    )
                    .document_child(
                        div()
                            .text_center()
                            .text_size(px(11.5))
                            .line_height(px(17.0))
                            .text_color(p::muted())
                            .document_child(detail.to_string()),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn dock_resize_handle(&self, side: DockSide, cx: &mut Context<Self>) -> AnyElement {
        let key = match side {
            DockSide::Left => "left-dock-resize",
            DockSide::Right => "right-dock-resize",
        };
        let hovered = self.resize_handles.hovered.contains(key);
        let dragging = matches!(
            self.resize_drag.as_ref(),
            Some(ResizeDrag::Dock { side: drag_side, .. }) if *drag_side == side
        );
        let transition = self.resize_handles.transitions.get(key).copied();
        let accent_alpha = if matches!(side, DockSide::Right) && (dragging || hovered) {
            0.7
        } else if dragging {
            RESIZE_HANDLE_ACTIVE_ALPHA
        } else if hovered {
            RESIZE_HANDLE_HOVER_ALPHA
        } else {
            0.0
        };
        let accent = div()
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(if matches!(side, DockSide::Right) {
                2.0
            } else {
                DOCK_RESIZE_LINE_WIDTH
            }))
            .bg(p::primary_alpha(accent_alpha));
        let accent = if !dragging {
            if let Some(transition) = transition {
                accent
                    .with_animation(
                        SharedString::from(format!(
                            "resize-handle-color-{key}-{}",
                            transition.generation
                        )),
                        Animation::new(Duration::from_millis(ui_core::MOTION.fast))
                            .with_easing(tailwind_ease_out),
                        move |line, progress| {
                            let alpha =
                                resize_handle_transition_alpha(transition.visible, progress);
                            line.bg(p::primary_alpha(if matches!(side, DockSide::Right) {
                                alpha * 0.7 / RESIZE_HANDLE_HOVER_ALPHA
                            } else {
                                alpha
                            }))
                        },
                    )
                    .into_any_element()
            } else {
                accent.into_any_element()
            }
        } else {
            accent.into_any_element()
        };

        div()
            .id(key)
            .absolute()
            .top_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .when(matches!(side, DockSide::Left), |handle| {
                handle.right(px(-4.0))
            })
            .when(matches!(side, DockSide::Right), |handle| {
                handle.left(px(-4.0))
            })
            .w(px(DOCK_RESIZE_HIT_WIDTH))
            .cursor(CursorStyle::ResizeLeftRight)
            .on_hover(cx.listener(move |shell, hovered: &bool, _window, cx| {
                shell.set_resize_handle_hover(key.to_string(), *hovered, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |shell, event: &MouseDownEvent, _window, cx| {
                    shell.start_dock_resize(side, f32::from(event.position.x));
                    cx.stop_propagation();
                }),
            )
            // No resting rule: the boundary a dock shows is the pane card's own
            // border. The handle only tints while hovered or dragged.
            .document_child(accent)
            .into_any_element()
    }

    fn set_resize_handle_hover(&mut self, key: String, visible: bool, cx: &mut Context<Self>) {
        let changed = if visible {
            self.resize_handles.hovered.insert(key.clone())
        } else {
            self.resize_handles.hovered.remove(&key)
        };
        if !changed {
            return;
        }

        self.resize_handles.generation = self.resize_handles.generation.wrapping_add(1);
        let generation = self.resize_handles.generation;
        self.resize_handles.transitions.insert(
            key.clone(),
            ResizeHandleTransition {
                visible,
                generation,
            },
        );
        cx.notify();
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(ui_core::MOTION.fast))
                .await;
            let _ = shell.update(cx, |shell, cx| {
                if shell
                    .resize_handles
                    .transitions
                    .get(&key)
                    .is_some_and(|transition| transition.generation == generation)
                {
                    shell.resize_handles.transitions.remove(&key);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn split_resize_handle(
        &self,
        split: &PaneSplit,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let split = split.clone();
        let direction = split.direction;
        let hover_group = SharedString::from(format!("split-resize-hover-{}", split.id));
        div()
            .id(SharedString::from(format!("split-resize-{}", split.id)))
            .flex_none()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .group(hover_group.clone())
            .when(direction == SplitDirection::Horizontal, |handle| {
                handle
                    // Keep the divider visually one pixel wide while matching
                    // the baseline's forgiving seven-pixel pointer target.
                    .w(px(7.0))
                    .h_full()
                    .mx(px(-3.0))
                    .cursor(CursorStyle::ResizeLeftRight)
            })
            .when(direction == SplitDirection::Vertical, |handle| {
                handle
                    .h(px(7.0))
                    .w_full()
                    .my(px(-3.0))
                    .cursor(CursorStyle::ResizeUpDown)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |shell, event: &MouseDownEvent, window, cx| {
                    shell.start_split_resize(&split, event, window);
                    cx.stop_propagation();
                }),
            )
            .document_child(
                div()
                    .flex_none()
                    .when(direction == SplitDirection::Horizontal, |line| {
                        line.w(px(1.0)).h_full()
                    })
                    .when(direction == SplitDirection::Vertical, |line| {
                        line.h(px(1.0)).w_full()
                    })
                    .bg(p::card_border())
                    .group_hover(hover_group, |style| style.bg(p::blue())),
            )
            .into_any_element()
    }

    pub(super) fn pane_drop_zones(
        &self,
        pane_id: PaneId,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if !cx.has_active_drag() {
            return Vec::new();
        }
        let selected = self
            .pane_drop_preview
            .filter(|(pane, _)| *pane == pane_id)
            .map(|(_, edge)| edge);
        let preview = selected.map(|edge| {
            let [left, top, width, height] = crate::workspace_shell::split_drop_region(edge);
            div()
                .absolute()
                .left(relative(left))
                .top(relative(top))
                .w(relative(width))
                .h(relative(height))
                .border_1()
                .border_color(p::primary_alpha(0.55))
                .bg(p::primary_alpha(0.15))
                .into_any_element()
        });
        vec![div()
            .id(SharedString::from(format!("pane-drop-{pane_id}")))
            .absolute()
            .inset_0()
            .on_drag_move(cx.listener(
                move |shell, event: &gpui::DragMoveEvent<TabDrag>, _window, cx| {
                    let next = event.bounds.contains(&event.event.position).then(|| {
                        let local = event.event.position - event.bounds.origin;
                        (
                            pane_id,
                            crate::workspace_shell::split_drop_edge(
                                f32::from(event.bounds.size.width),
                                f32::from(event.bounds.size.height),
                                f32::from(local.x),
                                f32::from(local.y),
                            ),
                        )
                    });
                    if next != shell.pane_drop_preview
                        && (next.is_some()
                            || shell
                                .pane_drop_preview
                                .is_some_and(|(pane, _)| pane == pane_id))
                    {
                        shell.pane_drop_preview = next;
                        cx.notify();
                    }
                },
            ))
            .on_drop(cx.listener(move |shell, drag: &TabDrag, _window, cx| {
                let edge = shell
                    .pane_drop_preview
                    .take()
                    .filter(|(pane, _)| *pane == pane_id)
                    .map(|(_, edge)| edge)
                    .unwrap_or(DropEdge::Center);
                shell.drop_tab(drag.tab_id, pane_id, None, edge, cx);
            }))
            .when(cx.has_active_drag(), |zone| zone.children(preview))
            .into_any_element()]
    }
}

/// A tree row's look. Where it sits (width, inset) is the caller's choice.
pub(super) fn tree_row_base(
    id: SharedString,
    indent: f32,
    selected: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(28.0))
        .pl(px(indent))
        .pr(px(8.0))
        .flex()
        .items_center()
        .rounded(px(6.0))
        .cursor_pointer()
        .text_size(px(12.0))
        .text_color(p::muted())
        .hover(|style| style.bg(p::hover()).text_color(p::text()))
        .when(selected, |row| {
            row.bg(p::primary_alpha(0.1)).text_color(p::text())
        })
}

/// Where a source-control file row sits: the flat list names the folder next
/// to the file, the tree indents it under its folder row instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReviewFileRowLayout {
    List,
    Tree { depth: usize },
}

const REVIEW_ROW_HEIGHT: f32 = 28.0;
const REVIEW_BADGE_SIZE: f32 = 16.0;
const REVIEW_CHEVRON_SIZE: f32 = 13.0;
const REVIEW_TREE_BASE: f32 = 6.0;
const REVIEW_TREE_STEP: f32 = 17.0;

/// Left padding of a changed-files row at `depth`. Files and folders share it,
/// so a file's icon sits where a sibling folder's chevron does.
pub(super) fn review_tree_indent(depth: usize) -> f32 {
    REVIEW_TREE_BASE + depth as f32 * REVIEW_TREE_STEP
}

/// X offsets of the vertical guides a row at `depth` draws: one per ancestor
/// folder, through the centre of that folder's chevron.
pub(super) fn review_indent_guide_offsets(depth: usize) -> Vec<f32> {
    (0..depth)
        .map(|level| review_tree_indent(level) + REVIEW_CHEVRON_SIZE / 2.0)
        .collect()
}

fn review_indent_guides(depth: usize) -> Vec<gpui::Div> {
    review_indent_guide_offsets(depth)
        .into_iter()
        .map(|offset| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(offset))
                .w(px(1.0))
                .bg(p::card_border())
        })
        .collect()
}

/// The mark a folder that holds changed files carries in both trees.
fn change_folder_dot() -> gpui::Div {
    div()
        .flex_none()
        .size(px(7.0))
        .mr(px(4.5))
        .rounded_full()
        .bg(gpui::Rgba {
            a: 0.55,
            ..p::blue()
        })
}

fn review_status_badge(
    id: String,
    change: ReviewChangeKind,
    description: &'static str,
    cx: &Context<ChroShell>,
) -> gpui::Stateful<gpui::Div> {
    let color = review_change_color(change);
    let glyph = change.badge_glyph();
    let glyph_size = if glyph == "circle-filled" { 6.0 } else { 11.0 };
    div()
        .id(SharedString::from(id))
        .flex_none()
        .size(px(REVIEW_BADGE_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .border(px(1.5))
        .border_color(color)
        .tooltip_text(cx, description, ui_core::MOTION.tooltip_dense_delay)
        .child(crate::icons::icon_with_stroke(
            glyph, glyph_size, color, 2.6,
        ))
}

fn review_change_color(change: ReviewChangeKind) -> gpui::Rgba {
    match change {
        ReviewChangeKind::Added | ReviewChangeKind::Untracked => p::added(),
        ReviewChangeKind::Modified | ReviewChangeKind::TypeChange => p::blue(),
        ReviewChangeKind::Deleted => p::deleted(),
        ReviewChangeKind::Renamed | ReviewChangeKind::Copied => p::blue(),
        ReviewChangeKind::Unknown => p::tree_text(),
    }
}

#[cfg(test)]
mod accessibility_tests {
    use std::rc::Rc;

    use super::super::test_host::{open_fixture_project, open_window};
    use super::*;
    use crate::accessibility::AccessibilityAction;

    /// The published nodes by label, with their bounds in logical px (the
    /// tree carries device px).
    fn published(
        shell: &Entity<ChroShell>,
        cx: &mut gpui::VisualTestContext,
    ) -> Vec<(String, Option<String>, accesskit::Rect)> {
        cx.update(|window, cx| {
            let scale = f64::from(window.scale_factor());
            shell
                .read(cx)
                .accessibility_snapshot(window, cx)
                .update()
                .nodes
                .iter()
                .filter_map(|(_, node)| {
                    let bounds = node.bounds()?;
                    Some((
                        node.label()?.to_owned(),
                        node.value().map(str::to_owned),
                        accesskit::Rect::new(
                            bounds.x0 / scale,
                            bounds.y0 / scale,
                            bounds.x1 / scale,
                            bounds.y1 / scale,
                        ),
                    ))
                })
                .collect()
        })
    }

    /// Lets real time pass on the window's clock so the services deliver
    /// what they hold.
    fn settle(clock: &crate::shell::host::ManualClock, cx: &mut gpui::VisualTestContext) {
        for _ in 0..10 {
            let tick = std::time::Duration::from_millis(50);
            clock.advance(tick);
            cx.executor().advance_clock(tick);
            cx.run_until_parked();
        }
    }

    fn find<'a>(
        nodes: &'a [(String, Option<String>, accesskit::Rect)],
        label: &str,
    ) -> Option<&'a (String, Option<String>, accesskit::Rect)> {
        nodes.iter().find(|(published, _, _)| published == label)
    }

    #[gpui::test]
    fn source_control_controls_are_published_where_they_are_painted(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        let project = open_fixture_project(&shell, cx);
        let scope = backend_protocol::GitScope::Project(project);
        let snapshot = crate::review_state::ReviewSnapshot {
            status: Some(
                serde_json::from_value(serde_json::json!({
                    "status": {
                        "staged": [],
                        "modified": [{"path": "README.md", "status": "modified"}],
                        "untracked": [],
                        "hasChanges": true,
                    },
                    "currentBranch": "main",
                    "commitsAhead": 0,
                    "commitsBehind": 0,
                }))
                .expect("a status"),
            ),
            ..Default::default()
        };
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.workspace.chrome.right_dock.collapsed = false;
                shell.select_right_panel(RightDockPanel::SourceControl, window, cx);
            })
        });
        // The panel's own refresh fails against the test host; then the
        // repository's state arrives as the review driver delivers it, taken
        // off the queue so the driver does not fetch it again.
        cx.run_until_parked();
        cx.update(|_, cx| {
            shell.update(cx, |shell, _| {
                let generation = shell
                    .api
                    .request_review_refresh(scope, crate::review_state::RefreshTrigger::Background);
                assert_eq!(shell.api.drain_review_refreshes(), [(scope, generation)]);
                shell
                    .api
                    .publish_review_refresh(scope, generation, Ok(snapshot));
            })
        });
        settle(&clock, cx);

        let nodes = published(&shell, cx);
        let labels = nodes
            .iter()
            .map(|(label, _, _)| label.as_str())
            .collect::<Vec<_>>();
        let (dock_left, dock_right) = cx.update(|window, cx| {
            let width = f64::from(f32::from(window.viewport_size().width));
            let dock = f64::from(shell.read(cx).workspace.chrome.right_dock.width);
            (width - dock, width)
        });
        for label in [
            "Stage All",
            "Commit",
            "Push",
            ui_core::i18n::Locale::En
                .original_text(ui_core::i18n::TranslationKey::SourceControlRefresh),
            "Branch: main",
            "README.md, modified",
            "Stage Changes",
            "Commit message",
        ] {
            let (_, _, bounds) =
                find(&nodes, label).unwrap_or_else(|| panic!("{label} is published: {labels:?}"));
            assert!(
                bounds.x0 >= dock_left - 0.5 && bounds.x1 <= dock_right + 0.5,
                "{label} lies in the dock ({dock_left}..{dock_right}): {bounds:?}"
            );
            assert!(
                bounds.width() > 0.0 && bounds.height() > 0.0,
                "{label}: {bounds:?}"
            );
        }
        let toolbar = find(&nodes, "Stage All").unwrap().2;
        let row = find(&nodes, "README.md, modified").unwrap().2;
        assert!(
            row.y0 >= toolbar.y1,
            "the file row is painted below the toolbar: {row:?} {toolbar:?}"
        );
        assert_eq!(
            row.height(),
            f64::from(REVIEW_ROW_HEIGHT),
            "a row is one row tall"
        );

        // Actions go to the control they name.
        let control = |key: String| super::super::accessibility::painted::control(&key);
        let scope_key = review_scope_key(scope);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.perform_accessibility_action(
                    AccessibilityAction {
                        control: control(format!("review-commit-message-{scope_key}")),
                        action: accesskit::Action::SetValue,
                        value: Some("Fix the greeting".into()),
                    },
                    window,
                    cx,
                );
                shell.perform_accessibility_action(
                    AccessibilityAction {
                        control: control(format!("review-section-{scope_key}-unstaged")),
                        action: accesskit::Action::Click,
                        value: None,
                    },
                    window,
                    cx,
                );
            })
        });
        settle(&clock, cx);
        let nodes = published(&shell, cx);
        assert_eq!(
            find(&nodes, "Commit message").and_then(|(_, value, _)| value.as_deref()),
            Some("Fix the greeting")
        );
        assert!(
            find(&nodes, "README.md, modified").is_none(),
            "collapsing the section took its row out of the tree"
        );
    }

    #[gpui::test]
    fn a_large_change_set_builds_only_the_rows_in_view(cx: &mut gpui::TestAppContext) {
        const FILES: usize = 5_000;
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        let project = open_fixture_project(&shell, cx);
        let scope = backend_protocol::GitScope::Project(project);
        let modified = (0..FILES)
            .map(|index| serde_json::json!({"path": format!("assets/{index:05}.png"), "status": "modified"}))
            .collect::<Vec<_>>();
        let snapshot = crate::review_state::ReviewSnapshot {
            status: Some(
                serde_json::from_value(serde_json::json!({
                    "status": {
                        "staged": [],
                        "modified": modified,
                        "untracked": [],
                        "hasChanges": true,
                    },
                    "currentBranch": "main",
                    "commitsAhead": 0,
                    "commitsBehind": 0,
                }))
                .expect("a status"),
            ),
            ..Default::default()
        };
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.workspace.chrome.right_dock.collapsed = false;
                shell.select_right_panel(RightDockPanel::SourceControl, window, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            shell.update(cx, |shell, _| {
                let generation = shell
                    .api
                    .request_review_refresh(scope, crate::review_state::RefreshTrigger::Background);
                assert_eq!(shell.api.drain_review_refreshes(), [(scope, generation)]);
                shell
                    .api
                    .publish_review_refresh(scope, generation, Ok(snapshot));
            })
        });
        settle(&clock, cx);

        let file_rows = |nodes: &[(String, Option<String>, accesskit::Rect)]| {
            nodes
                .iter()
                .filter(|(label, _, _)| label.ends_with(", modified"))
                .map(|(label, _, _)| label.clone())
                .collect::<Vec<_>>()
        };
        let nodes = published(&shell, cx);
        let visible = file_rows(&nodes);
        let viewport = cx.update(|window, _| f32::from(window.viewport_size().height));
        assert!(
            !visible.is_empty() && visible.len() as f32 <= viewport / REVIEW_ROW_HEIGHT + 2.0,
            "a screenful of {FILES} rows is built: {}",
            visible.len()
        );
        assert_eq!(visible[0], "assets/00000.png, modified");
        assert!(
            nodes
                .iter()
                .any(|(label, _, _)| label.ends_with(&format!("({FILES})"))),
            "the header counts every file"
        );

        // Scrolling to the end builds the last rows, all of them reachable
        // without paging.
        cx.update(|_, cx| {
            let list = shell
                .read(cx)
                .source_control_lists
                .borrow()
                .get(&scope)
                .map(|list| list.scroll_handle())
                .expect("the list is shown");
            // Both section headers precede the files.
            list.scroll_to_item(FILES + 1, gpui::ScrollStrategy::Bottom);
        });
        cx.update(|window, _| window.refresh());
        settle(&clock, cx);
        let visible = file_rows(&published(&shell, cx));
        assert_eq!(
            visible.last().map(String::as_str),
            Some(format!("assets/{:05}.png, modified", FILES - 1).as_str())
        );
    }

    #[gpui::test]
    fn file_tree_rows_are_published_and_open_what_they_name(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        let project = open_fixture_project(&shell, cx);
        let scope = backend_protocol::WorkspaceScope::Project(project);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.workspace.chrome.right_dock.collapsed = false;
                shell.select_right_panel(RightDockPanel::FileTree, window, cx);
            })
        });
        settle(&clock, cx);
        let entry = |name: &str, kind: &str| {
            serde_json::json!({
                "type": kind, "name": name, "displayName": name, "relativePath": name,
                "extension": null, "hasChildren": kind == "directory", "size": null,
                "modifiedAt": null, "createdAt": null,
            })
        };
        let entries: Vec<backend_protocol::ProjectEntry> =
            serde_json::from_value(serde_json::json!([
                entry("src", "directory"),
                entry("README.md", "file")
            ]))
            .expect("entries");
        cx.update(|_, cx| {
            shell.update(cx, |shell, _| {
                shell.api.request_workspace_tree(scope, None, true);
                let request = shell
                    .api
                    .drain_workspace_tree_loads()
                    .into_iter()
                    .find(|request| request.scope == scope && request.relative_path.is_none())
                    .expect("the root listing is requested");
                shell.api.publish_workspace_tree(request, Ok(entries));
            })
        });
        settle(&clock, cx);

        let nodes = published(&shell, cx);
        let labels = nodes
            .iter()
            .map(|(label, _, _)| label.as_str())
            .collect::<Vec<_>>();
        let src = find(&nodes, "src")
            .unwrap_or_else(|| panic!("src is published: {labels:?}"))
            .2;
        let readme = find(&nodes, "README.md")
            .unwrap_or_else(|| panic!("README.md is published: {labels:?}"))
            .2;
        assert!(
            readme.y0 >= src.y1 - 0.5,
            "rows are published in their painted order"
        );
        assert_eq!(readme.x0, src.x0, "rows at one depth share their indent");

        let key = format!("file-tree-row-{scope:?}-README.md");
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.perform_accessibility_action(
                    AccessibilityAction {
                        control: super::super::accessibility::painted::control(&key),
                        action: accesskit::Action::Click,
                        value: None,
                    },
                    window,
                    cx,
                )
            })
        });
        settle(&clock, cx);
        let opened = cx.update(|_, cx| {
            shell
                .read(cx)
                .workspace
                .layout
                .active_tab()
                .map(|tab| tab.kind.clone())
        });
        assert!(
            matches!(&opened, Some(TabKind::File { path, .. }) if path == "README.md"),
            "pressing the row opened the file: {opened:?}"
        );
    }

    /// The search box's suggestion list, driven only by keys typed into the
    /// box: Enter reaches the input as its submit action, so this covers the
    /// path a key-event handler never sees.
    #[gpui::test]
    fn search_box_completes_operators_and_folders_from_the_keyboard(cx: &mut gpui::TestAppContext) {
        use crate::search_suggestions::{FolderSuggestions, SearchOperator, SearchSuggestion};
        use crate::services::FolderSuggestionRequest;

        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        let project = open_fixture_project(&shell, cx);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.workspace.chrome.right_dock.collapsed = false;
                shell.select_right_panel(RightDockPanel::Search, window, cx);
                shell
                    .file_search_input
                    .read(cx)
                    .focus_handle()
                    .focus(window, cx);
            })
        });
        cx.run_until_parked();
        let query = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                shell
                    .read(cx)
                    .file_search_input
                    .read(cx)
                    .content()
                    .to_string()
            })
        };
        let suggestions = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let shell = shell.read(cx);
                let query = shell.file_search_input.read(cx).content().to_string();
                shell.file_search_suggestions(&query, cx)
            })
        };

        cx.simulate_input("pa");
        assert_eq!(
            suggestions(cx),
            [
                SearchSuggestion::OptionsHeader,
                SearchSuggestion::Operator(SearchOperator::Path)
            ]
        );
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(query(cx), "path:");

        // The backend answers the folder request for the empty operand.
        settle(&clock, cx);
        cx.update(|_, cx| {
            let api = &shell.read(cx).api;
            let generation = api.request_project_folder_suggestions(project, String::new());
            api.publish_project_folder_suggestions(
                FolderSuggestionRequest {
                    project_id: project,
                    partial: String::new(),
                    generation,
                },
                Ok(["src", "src/my notes"]
                    .into_iter()
                    .map(|path| backend_protocol::ProjectSearchResult {
                        path: path.into(),
                        is_file: false,
                        match_type: "DirectoryName".into(),
                        line_matches: Vec::new(),
                        modified_at: None,
                    })
                    .collect()),
            );
        });
        settle(&clock, cx);
        assert_eq!(
            cx.update(|_, cx| shell
                .read(cx)
                .workspace_store
                .read(cx)
                .project_folder_suggestions()
                .get(&project)
                .cloned()),
            Some(FolderSuggestions {
                partial: String::new(),
                folders: vec!["src".into(), "src/my notes".into()],
            })
        );
        assert_eq!(
            suggestions(cx),
            [
                SearchSuggestion::Folder("src".into()),
                SearchSuggestion::Folder("src/my notes".into())
            ]
        );
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        assert_eq!(query(cx), "path:\"src/my notes\" ");
        assert_eq!(
            suggestions(cx).first(),
            Some(&SearchSuggestion::OptionsHeader),
            "after a finished operand the operators are offered again"
        );

        cx.simulate_keystrokes("escape");
        assert_eq!(suggestions(cx), []);

        // A word no operator starts with closes the list, so Enter searches
        // and records the query.
        cx.simulate_input("readme");
        assert_eq!(suggestions(cx), []);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(query(cx), "path:\"src/my notes\" readme");
        assert_eq!(
            cx.update(|_, cx| shell.read(cx).file_search_history.clone()),
            ["path:\"src/my notes\" readme"]
        );
    }
}
