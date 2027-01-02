//! Focus-scoped approval interaction orchestration.
use super::super::*;
use crate::approval_ui::{CardAction, CardText};

fn question_continue_shortcut(
    key: &str,
    modifiers: gpui::Modifiers,
    multi_select: bool,
    composing: bool,
) -> bool {
    !composing
        && multi_select
        && (modifiers.platform || modifiers.control)
        && !modifiers.alt
        && !modifiers.shift
        && matches!(key, "enter" | "return")
}

fn pending_rule_matches(
    id: &str,
    detail: server_contract::ApprovalDetailResponse,
) -> Vec<server_contract::RuleMatch> {
    detail
        .request
        .filter(|request| {
            request.id == id && detail.status == backend_protocol::ApprovalStatus::Pending
        })
        .map(|request| request.rule_matches)
        .unwrap_or_default()
}

impl ChroShell {
    /// The stream owns pending status. Fetch only the extra evidence and
    /// cache even empty results for the lifetime of this visible approval.
    pub(in crate::shell) fn approval_rule_matches(
        approval_id: String,
        backend: crate::services::backend::Backend,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Vec<server_contract::RuleMatch>> {
        let key = SharedString::from(format!("approval-policy-{approval_id}"));
        window.use_keyed_state(key, cx, |_, cx| {
            cx.spawn(async move |state, cx| {
                let detail = match backend.get_approval(&approval_id).await {
                    Ok(detail) => detail,
                    Err(_) => {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        if state.upgrade().is_none() {
                            return;
                        }
                        let Ok(detail) = backend.get_approval(&approval_id).await else {
                            return;
                        };
                        detail
                    }
                };
                let matches = pending_rule_matches(&approval_id, detail);
                if !matches.is_empty() {
                    let _ = state.update(cx, |rules, cx| {
                        *rules = matches;
                        cx.notify();
                    });
                }
            })
            .detach();
            Vec::new()
        })
    }

    pub(in crate::shell) fn approval_prompt_by_id(
        &self,
        approval_id: &str,
        cx: &App,
    ) -> Option<(TaskId, ApprovalPrompt)> {
        if self.session_ui.approval_completed.contains(approval_id) {
            return None;
        }
        self.sessions
            .read(cx)
            .approvals()
            .iter()
            .find_map(|(task_id, approvals)| {
                approvals.iter().find_map(|approval| {
                    let prompt = pending_approval_prompt(approval, approval.task_run_id)?;
                    (prompt.approval_id() == approval_id).then_some((*task_id, prompt))
                })
            })
    }

    pub(in crate::shell) fn approvals_for_tab(
        &self,
        tab_id: TabId,
        cx: &App,
    ) -> Vec<ApprovalPrompt> {
        let Some(task_id) = self.task_id_for_tab(tab_id) else {
            return Vec::new();
        };
        let Some(run_id) = self.selected_run_id_for_tab(tab_id, cx) else {
            return Vec::new();
        };
        crate::approval_ui::pending_prompts(
            self.sessions
                .read(cx)
                .approvals()
                .get(&task_id)
                .map(Vec::as_slice)
                .unwrap_or_default(),
            run_id,
            &self.session_ui.approval_completed,
        )
    }

    pub(in crate::shell) fn active_approval_for_tab(
        &self,
        tab_id: TabId,
        cx: &App,
    ) -> Option<ApprovalPrompt> {
        if self.manual_control(self.task_id_for_tab(tab_id)?, cx) {
            return None;
        }
        self.approvals_for_tab(tab_id, cx).into_iter().next()
    }

    pub(in crate::shell) fn approval_focused_control(
        &self,
        approval_id: &str,
        window: &Window,
    ) -> Option<String> {
        let prefix = format!("approval:{approval_id}:");
        self.header_focus.borrow().iter().find_map(|(key, focus)| {
            (key.starts_with(&prefix) && focus.is_focused(window))
                .then(|| key[prefix.len()..].to_string())
        })
    }

    pub(in crate::shell) fn ensure_approval_focus_notifications(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut handles = self
            .header_focus
            .borrow()
            .iter()
            .filter(|(key, _)| {
                key.strip_prefix("approval:")
                    .and_then(|key| key.split_once(':'))
                    .is_some_and(|(id, _)| self.approval_prompt_by_id(id, cx).is_some())
            })
            .map(|(key, focus)| (key.clone(), focus.clone()))
            .collect::<Vec<_>>();
        handles.extend(
            self.session_ui
                .approval_other_inputs
                .iter()
                .map(|(id, input)| {
                    (
                        format!("approval:{id}:other"),
                        input.read(cx).focus_handle(),
                    )
                }),
        );
        let keys = handles
            .iter()
            .map(|(key, _)| key.clone())
            .collect::<HashSet<_>>();
        self.session_ui
            .approval_focus_subscriptions
            .retain(|key, _| keys.contains(key));
        for (key, focus) in handles {
            if self
                .session_ui
                .approval_focus_subscriptions
                .get(&key)
                .is_some_and(|(observed, _)| observed == &focus)
            {
                continue;
            }
            let subscriptions = vec![
                cx.on_focus(&focus, window, |_shell, _window, cx| cx.notify()),
                cx.on_focus_out(&focus, window, |_shell, _event, _window, cx| cx.notify()),
            ];
            self.session_ui
                .approval_focus_subscriptions
                .insert(key, (focus, subscriptions));
        }
    }

    fn focus_approval_row(
        &self,
        approval_id: &str,
        row: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.header_focus_handle(format!("approval:{approval_id}:row:{row}"), cx)
            .focus(window, cx);
    }

    pub(in crate::shell) fn approval_control_measurement(
        &self,
        control: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shell = cx.weak_entity();
        canvas(
            move |bounds, _, cx| {
                let rect = ApprovalRowGeometry {
                    left: f32::from(bounds.origin.x),
                    top: f32::from(bounds.origin.y),
                    width: f32::from(bounds.size.width),
                    height: f32::from(bounds.size.height),
                };
                let shell = shell.clone();
                let control = control.clone();
                cx.defer(move |cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        if shell.session_ui.approval_control_geometries.get(&control) != Some(&rect)
                        {
                            shell
                                .session_ui
                                .approval_control_geometries
                                .insert(control, rect);
                            cx.notify();
                        }
                    });
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    pub(in crate::shell) fn toggle_question(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.session_ui.approval_collapsed.remove(id) {
            self.session_ui.approval_collapsed.insert(id.to_owned());
        }
        cx.notify();
    }

    pub(in crate::shell) fn sync_approval_state(&mut self, cx: &mut Context<Self>) {
        let pending = self
            .sessions
            .read(cx)
            .approvals()
            .values()
            .flat_map(|approvals| {
                approvals.iter().filter_map(|approval| {
                    let prompt = pending_approval_prompt(approval, approval.task_run_id)?;
                    Some((prompt.approval_id().to_string(), prompt))
                })
            })
            .collect::<Vec<_>>();
        let pending_ids = pending
            .iter()
            .map(|(approval_id, _)| approval_id.clone())
            .collect::<HashSet<_>>();
        self.session_ui
            .approval_completed
            .retain(|id| pending_ids.contains(id));
        self.session_ui.approval_collapsed.retain(|id| {
            pending_ids.contains(id) && !self.session_ui.approval_completed.contains(id)
        });
        self.session_ui
            .approval_control_geometries
            .retain(|control, _| {
                control
                    .split(':')
                    .nth(1)
                    .is_some_and(|id| pending_ids.contains(id))
            });
        let other_placeholder = self.text(T::QuestionOtherPlaceholder);
        for (approval_id, prompt) in pending {
            if let ApprovalPrompt::Questions { questions, .. } = prompt {
                self.session_ui
                    .approval_flows
                    .entry(approval_id.clone())
                    .or_insert_with(|| QuestionFlow::new(approval_id.clone()));
                if let std::collections::hash_map::Entry::Vacant(entry) = self
                    .session_ui
                    .approval_other_inputs
                    .entry(approval_id.clone())
                {
                    let input = Self::build_approval_other_input(
                        approval_id,
                        other_placeholder,
                        cx.weak_entity(),
                        cx,
                    );
                    entry.insert(input.clone());
                    let submit_on_plain_enter = questions
                        .first()
                        .is_some_and(|question| !question.multi_select);
                    cx.defer(move |cx| {
                        input.update(cx, |input, _cx| {
                            input.set_submit_on_plain_enter(submit_on_plain_enter);
                        });
                    });
                }
            }
        }
        self.session_ui
            .approval_flows
            .retain(|approval_id, _| pending_ids.contains(approval_id));
        self.session_ui
            .approval_other_inputs
            .retain(|approval_id, _| pending_ids.contains(approval_id));
        self.session_ui
            .approval_submitting
            .retain(|approval_id| pending_ids.contains(approval_id));
        self.session_ui
            .approval_errors
            .retain(|approval_id, _| pending_ids.contains(approval_id));
        self.session_ui
            .approval_question_heights
            .retain(|(approval_id, _), _| pending_ids.contains(approval_id));
        self.session_ui
            .approval_question_transitions
            .retain(|approval_id, _| pending_ids.contains(approval_id));
        self.session_ui
            .approval_selection_transitions
            .retain(|(approval_id, _), _| pending_ids.contains(approval_id));
        self.session_ui
            .approval_row_geometries
            .retain(|(approval_id, _, _), _| pending_ids.contains(approval_id));
        self.session_ui
            .approval_hover_transitions
            .retain(|(approval_id, _), _| pending_ids.contains(approval_id));
    }

    pub(in crate::shell) fn submit_approval_response(
        &mut self,
        approval_id: String,
        task_id: TaskId,
        response: backend_protocol::ApprovalResponse,
        cx: &mut Context<Self>,
    ) {
        if self.manual_control(task_id, cx)
            || self.session_ui.approval_completed.contains(&approval_id)
            || !self
                .session_ui
                .approval_submitting
                .insert(approval_id.clone())
        {
            return;
        }
        if let Some(flow) = self.session_ui.approval_flows.get_mut(&approval_id) {
            flow.submitting = true;
            flow.error = None;
        }
        let Some(tab_id) = self.session_tab_for_task(task_id) else {
            self.session_ui.approval_submitting.remove(&approval_id);
            return;
        };
        self.session_ui.approval_errors.remove(&approval_id);
        if let Some(input) = self
            .session_ui
            .approval_other_inputs
            .get(&approval_id)
            .cloned()
        {
            cx.defer(move |cx| input.update(cx, |input, cx| input.set_disabled(true, cx)));
        }
        self.api.request_approval_response(PendingApprovalResponse {
            tab_id: tab_id.as_uuid(),
            task_id,
            approval_id,
            response,
        });
        cx.notify();
    }

    pub(in crate::shell) fn sync_approval_other_content(
        &self,
        approval_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self
            .session_ui
            .approval_other_inputs
            .get(approval_id)
            .cloned()
        else {
            return;
        };
        let Some(flow) = self.session_ui.approval_flows.get(approval_id) else {
            return;
        };
        let content = flow
            .answers
            .get(&flow.index)
            .map(|answer| answer.other.clone())
            .unwrap_or_default();
        let submit_on_plain_enter = self
            .approval_prompt_by_id(approval_id, cx)
            .and_then(|(_, prompt)| match prompt {
                ApprovalPrompt::Questions { questions, .. } => questions
                    .get(flow.index)
                    .map(|question| !question.multi_select),
                _ => None,
            })
            .unwrap_or(false);
        cx.defer(move |cx| {
            input.update(cx, |input, cx| {
                input.set_submit_on_plain_enter(submit_on_plain_enter);
                input.set_content(content, cx);
            });
        });
    }

    pub(in crate::shell) fn begin_approval_question_transition(
        &mut self,
        approval_id: &str,
        from_index: usize,
        to_index: usize,
        cx: &mut Context<Self>,
    ) {
        let from_height = self
            .session_ui
            .approval_question_transitions
            .get(approval_id)
            .and_then(|transition| transition.to_height)
            .or_else(|| {
                self.session_ui
                    .approval_question_heights
                    .get(&(approval_id.to_string(), from_index))
                    .copied()
            });
        let Some(from_height) = from_height else {
            return;
        };
        let to_height = self
            .session_ui
            .approval_question_heights
            .get(&(approval_id.to_string(), to_index))
            .copied();
        self.session_ui.approval_question_transition_generation = self
            .session_ui
            .approval_question_transition_generation
            .wrapping_add(1);
        let generation = self.session_ui.approval_question_transition_generation;
        self.session_ui.approval_question_transitions.insert(
            approval_id.to_string(),
            ApprovalQuestionTransition {
                from_height,
                to_index,
                to_height,
                generation,
                started: false,
            },
        );
        if to_height.is_some() {
            self.start_approval_question_transition(approval_id, cx);
        } else {
            // Hold the old natural height for one layout pass while the new
            // question is measured inside the clipped region.
            cx.notify();
        }
    }

    pub(in crate::shell) fn record_approval_question_height(
        &mut self,
        approval_id: String,
        question_index: usize,
        height: f32,
        cx: &mut Context<Self>,
    ) {
        if !height.is_finite() || height <= 0.0 {
            return;
        }
        let cache_key = (approval_id.clone(), question_index);
        let changed = self
            .session_ui
            .approval_question_heights
            .get(&cache_key)
            .is_none_or(|previous| (previous - height).abs() > 0.5);
        if changed {
            self.session_ui
                .approval_question_heights
                .insert(cache_key, height);
        }
        let transition_waiting = self
            .session_ui
            .approval_question_transitions
            .get(&approval_id)
            .is_some_and(|transition| {
                transition.to_index == question_index && transition.to_height.is_none()
            });
        if transition_waiting {
            if let Some(transition) = self
                .session_ui
                .approval_question_transitions
                .get_mut(&approval_id)
            {
                transition.to_height = Some(height);
            }
            self.start_approval_question_transition(&approval_id, cx);
        } else if changed {
            cx.notify();
        }
    }

    pub(in crate::shell) fn start_approval_question_transition(
        &mut self,
        approval_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(transition) = self
            .session_ui
            .approval_question_transitions
            .get_mut(approval_id)
        else {
            return;
        };
        if transition.started || transition.to_height.is_none() {
            return;
        }
        transition.started = true;
        let generation = transition.generation;
        let approval_id = approval_id.to_string();
        cx.notify();
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(240))
                .await;
            let _ = shell.update(cx, |shell, cx| {
                if shell
                    .session_ui
                    .approval_question_transitions
                    .get(&approval_id)
                    .is_some_and(|transition| transition.generation == generation)
                {
                    shell
                        .session_ui
                        .approval_question_transitions
                        .remove(&approval_id);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(in crate::shell) fn record_approval_row_geometry(
        &mut self,
        approval_id: String,
        question_index: usize,
        row_index: usize,
        geometry: ApprovalRowGeometry,
        cx: &mut Context<Self>,
    ) {
        if !geometry.top.is_finite()
            || !geometry.left.is_finite()
            || !geometry.width.is_finite()
            || !geometry.height.is_finite()
            || geometry.width <= 0.0
            || geometry.height <= 0.0
        {
            return;
        }
        let key = (approval_id, question_index, row_index);
        let changed = self
            .session_ui
            .approval_row_geometries
            .get(&key)
            .is_none_or(|previous| {
                (previous.top - geometry.top).abs() > 0.5
                    || (previous.left - geometry.left).abs() > 0.5
                    || (previous.width - geometry.width).abs() > 0.5
                    || (previous.height - geometry.height).abs() > 0.5
            });
        if changed {
            self.session_ui
                .approval_row_geometries
                .insert(key, geometry);
            cx.notify();
        }
    }

    pub(in crate::shell) fn begin_approval_hover_transition(
        &mut self,
        approval_id: &str,
        question_index: usize,
        from_row: Option<usize>,
        to_row: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let now = ShellHost::now(cx);
        let key = (approval_id.to_string(), question_index);
        if from_row == to_row {
            return;
        }
        if from_row.is_none() && to_row.is_none() {
            self.session_ui.approval_hover_transitions.remove(&key);
            return;
        }
        let previous_transition = self
            .session_ui
            .approval_hover_transitions
            .get(&key)
            .copied();
        let geometry_for = |row: usize| {
            self.session_ui
                .approval_row_geometries
                .get(&(approval_id.to_string(), question_index, row))
                .copied()
        };
        let (from_geometry, from_opacity) = previous_transition.map_or(
            (
                from_row.and_then(geometry_for),
                from_row.map_or(0.0, |_| 1.0),
            ),
            |previous| {
                let duration_ms = if previous.to_row.is_some() {
                    80.0
                } else {
                    60.0
                };
                let progress = (now
                    .saturating_duration_since(previous.started_at)
                    .as_secs_f32()
                    * 1_000.0
                    / duration_ms)
                    .clamp(0.0, 1.0);
                let from = previous
                    .from_geometry
                    .or_else(|| previous.from_row.and_then(geometry_for));
                let to = previous
                    .to_row
                    .and_then(geometry_for)
                    .or_else(|| previous.from_row.and_then(geometry_for));
                let geometry = match (from, to, previous.to_row) {
                    (Some(from), Some(to), Some(_)) => {
                        Some(approval_hover_geometry(from, to, progress))
                    }
                    (Some(from), _, _) => Some(from),
                    (_, Some(to), _) => Some(to),
                    _ => None,
                };
                (
                    geometry,
                    approval_hover_opacity(
                        previous.from_opacity,
                        previous.to_row.is_some(),
                        progress,
                    ),
                )
            },
        );
        self.session_ui.approval_hover_transition_generation = self
            .session_ui
            .approval_hover_transition_generation
            .wrapping_add(1);
        let generation = self.session_ui.approval_hover_transition_generation;
        self.session_ui.approval_hover_transitions.insert(
            key.clone(),
            ApprovalHoverTransition {
                from_row,
                to_row,
                generation,
                started_at: now,
                from_geometry,
                from_opacity,
            },
        );
        cx.notify();
        let duration = if to_row.is_some() { 80 } else { 60 };
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(duration))
                .await;
            let _ = shell.update(cx, |shell, cx| {
                if shell
                    .session_ui
                    .approval_hover_transitions
                    .get(&key)
                    .is_some_and(|transition| transition.generation == generation)
                {
                    shell.session_ui.approval_hover_transitions.remove(&key);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(in crate::shell) fn set_approval_active_row(
        &mut self,
        approval_id: &str,
        question_index: usize,
        row: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let Some(flow) = self.session_ui.approval_flows.get_mut(approval_id) else {
            return;
        };
        let cleared_focus = flow.focused_row.take().is_some();
        let previous = flow.active_row;
        if previous == row {
            if cleared_focus {
                cx.notify();
            }
            return;
        }
        flow.active_row = row;
        self.begin_approval_hover_transition(approval_id, question_index, previous, row, cx);
    }

    pub(in crate::shell) fn approval_hover_background(
        &self,
        approval_id: &str,
        question_index: usize,
        active_row: Option<usize>,
    ) -> Option<AnyElement> {
        let key = (approval_id.to_string(), question_index);
        let transition = self
            .session_ui
            .approval_hover_transitions
            .get(&key)
            .copied();
        let origin = self.session_ui.approval_row_geometries.get(&(
            approval_id.to_string(),
            question_index,
            0,
        ))?;
        let geometry_for = |row: usize| {
            self.session_ui
                .approval_row_geometries
                .get(&(approval_id.to_string(), question_index, row))
                .copied()
        };
        let relative_geometry = |geometry: ApprovalRowGeometry| ApprovalRowGeometry {
            top: geometry.top - origin.top,
            left: geometry.left - origin.left,
            width: geometry.width,
            height: geometry.height,
        };
        let target_row = transition
            .and_then(|transition| transition.to_row.or(transition.from_row))
            .or(active_row)?;
        let target = relative_geometry(geometry_for(target_row)?);

        let Some(transition) = transition else {
            return Some(
                div()
                    .absolute()
                    .top(px(target.top))
                    .left(px(target.left))
                    .w(px(target.width))
                    .h(px(target.height))
                    .rounded(px(6.0))
                    .bg(p::hover())
                    .into_any_element(),
            );
        };
        let from = transition
            .from_geometry
            .map(relative_geometry)
            .or_else(|| {
                transition
                    .from_row
                    .and_then(geometry_for)
                    .map(relative_geometry)
            })
            .unwrap_or(target);
        let to = transition
            .to_row
            .and_then(geometry_for)
            .map(relative_geometry)
            .unwrap_or(target);
        let duration_ms = if transition.to_row.is_some() { 80 } else { 60 };
        Some(
            div()
                .absolute()
                .with_animation(
                    SharedString::from(format!(
                        "approval-proximity-hover-{approval_id}-{question_index}-{}",
                        transition.generation
                    )),
                    Animation::new(Duration::from_millis(duration_ms)),
                    move |indicator, progress| {
                        let geometry = if transition.to_row.is_some() {
                            approval_hover_geometry(from, to, progress)
                        } else {
                            to
                        };
                        let alpha = approval_hover_opacity(
                            transition.from_opacity,
                            transition.to_row.is_some(),
                            progress,
                        );
                        indicator
                            .top(px(geometry.top))
                            .left(px(geometry.left))
                            .w(px(geometry.width))
                            .h(px(geometry.height))
                            .rounded(px(6.0))
                            .bg(p::hover())
                            .opacity(alpha)
                    },
                )
                .into_any_element(),
        )
    }

    pub(in crate::shell) fn finish_or_advance_question_approval(
        &mut self,
        approval_id: &str,
        task_id: TaskId,
        questions: &[crate::approval_ui::UserQuestion],
        cx: &mut Context<Self>,
    ) {
        let Some(flow) = self.session_ui.approval_flows.get(approval_id) else {
            return;
        };
        if flow.submitting {
            return;
        }
        if flow.index + 1 < questions.len() {
            let from_index = flow.index;
            let to_index = from_index + 1;
            self.begin_approval_question_transition(approval_id, from_index, to_index, cx);
            if let Some(flow) = self.session_ui.approval_flows.get_mut(approval_id) {
                flow.change_question(to_index);
            }
            self.sync_approval_other_content(approval_id, cx);
            cx.notify();
            return;
        }
        let answers = flow.formatted_answers(questions);
        let response = if answers.is_empty() {
            denied_response(QUESTIONS_SKIPPED_MESSAGE)
        } else {
            approved_response(answers)
        };
        self.submit_approval_response(approval_id.to_string(), task_id, response, cx);
    }

    pub(in crate::shell) fn begin_approval_selection_transition(
        &mut self,
        approval_id: &str,
        question_index: usize,
        before: &[bool],
        after: &[bool],
        cx: &mut Context<Self>,
    ) {
        let now = ShellHost::now(cx);
        let key = (approval_id.to_string(), question_index);
        let Some((kind, gap_index)) = approval_selection_boundary(before, after) else {
            self.session_ui.approval_selection_transitions.remove(&key);
            return;
        };
        let (default_coverage, default_radius) = match kind {
            ApprovalSelectionBoundaryKind::Merge => (0.0, 6.0),
            ApprovalSelectionBoundaryKind::Split => (1.0, 0.0),
        };
        let (from_coverage, from_inner_radius) = self
            .session_ui
            .approval_selection_transitions
            .get(&key)
            .filter(|transition| transition.gap_index == gap_index)
            .map(|transition| {
                approval_selection_boundary_values(
                    transition.kind,
                    transition.from_coverage,
                    transition.from_inner_radius,
                    now.saturating_duration_since(transition.started_at)
                        .as_secs_f32()
                        * 1_000.0,
                )
            })
            .unwrap_or((default_coverage, default_radius));
        self.session_ui.approval_selection_transition_generation = self
            .session_ui
            .approval_selection_transition_generation
            .wrapping_add(1);
        let generation = self.session_ui.approval_selection_transition_generation;
        self.session_ui.approval_selection_transitions.insert(
            key.clone(),
            ApprovalSelectionBoundaryTransition {
                kind,
                gap_index,
                generation,
                started_at: now,
                from_coverage,
                from_inner_radius,
            },
        );
        cx.notify();
        let settle_ms = match kind {
            // Mirrors use-merge-split.tsx: 160ms edge + 70ms corner delay,
            // then an 80ms late commit buffer.
            ApprovalSelectionBoundaryKind::Merge => 310,
            ApprovalSelectionBoundaryKind::Split => 240,
        };
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(settle_ms))
                .await;
            let _ = shell.update(cx, |shell, cx| {
                if shell
                    .session_ui
                    .approval_selection_transitions
                    .get(&key)
                    .is_some_and(|transition| transition.generation == generation)
                {
                    shell.session_ui.approval_selection_transitions.remove(&key);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(in crate::shell) fn set_question_approval_other(
        &mut self,
        approval_id: &str,
        value: String,
        cx: &mut Context<Self>,
    ) {
        let Some((_task_id, ApprovalPrompt::Questions { questions, .. })) =
            self.approval_prompt_by_id(approval_id, cx)
        else {
            return;
        };
        let Some(flow) = self.session_ui.approval_flows.get_mut(approval_id) else {
            return;
        };
        if flow.submitting {
            return;
        }
        let index = flow.index;
        let Some(question) = questions.get(index) else {
            return;
        };
        let before = flow.answers.get(&index).cloned().unwrap_or_default();
        flow.set_other(value);
        let after = flow.answers.get(&index).cloned().unwrap_or_default();
        let before = approval_selected_row_flags(question, &before.selected, &before.other);
        let after = approval_selected_row_flags(question, &after.selected, &after.other);
        self.begin_approval_selection_transition(approval_id, index, &before, &after, cx);
        cx.notify();
    }

    pub(in crate::shell) fn select_question_approval_option(
        &mut self,
        approval_id: &str,
        option: String,
        cx: &mut Context<Self>,
    ) {
        let Some((task_id, ApprovalPrompt::Questions { questions, .. })) =
            self.approval_prompt_by_id(approval_id, cx)
        else {
            return;
        };
        let Some(flow) = self.session_ui.approval_flows.get_mut(approval_id) else {
            return;
        };
        if flow.submitting {
            return;
        }
        let Some(question) = questions.get(flow.index) else {
            return;
        };
        let multi_select = question.multi_select;
        let question_index = flow.index;
        let before = flow
            .answers
            .get(&question_index)
            .cloned()
            .unwrap_or_default();
        flow.active_row = question
            .options
            .iter()
            .position(|candidate| candidate.label == option);
        flow.select(question, &option);
        let after = flow
            .answers
            .get(&question_index)
            .cloned()
            .unwrap_or_default();
        let before = approval_selected_row_flags(question, &before.selected, &before.other);
        let after = approval_selected_row_flags(question, &after.selected, &after.other);
        self.begin_approval_selection_transition(approval_id, question_index, &before, &after, cx);
        if multi_select {
            cx.notify();
        } else {
            self.finish_or_advance_question_approval(approval_id, task_id, &questions, cx);
        }
    }

    pub(in crate::shell) fn move_from_approval_other(
        &mut self,
        approval_id: &str,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, ApprovalPrompt::Questions { questions, .. })) =
            self.approval_prompt_by_id(approval_id, cx)
        else {
            return false;
        };
        let Some(flow) = self.session_ui.approval_flows.get_mut(approval_id) else {
            return false;
        };
        if flow.submitting {
            return false;
        }
        let Some(question) = questions.get(flow.index) else {
            return false;
        };
        let count = question.options.len() + 1;
        let Some(next) = crate::approval_ui::move_approval_row(Some(count - 1), count, delta)
        else {
            return false;
        };
        if next == count - 1 {
            return false;
        }
        let index = flow.index;
        let previous = flow.active_row;
        flow.active_row = Some(next);
        flow.focused_row = Some(next);
        self.begin_approval_hover_transition(approval_id, index, previous, Some(next), cx);
        self.focus_approval_row(approval_id, next, window, cx);
        cx.notify();
        true
    }

    pub(in crate::shell) fn submit_question_other(
        &mut self,
        approval_id: &str,
        cx: &mut Context<Self>,
    ) {
        let multi = self
            .approval_prompt_by_id(approval_id, cx)
            .and_then(|(_, prompt)| match prompt {
                ApprovalPrompt::Questions { questions, .. } => self
                    .session_ui
                    .approval_flows
                    .get(approval_id)
                    .and_then(|flow| questions.get(flow.index))
                    .map(|question| question.multi_select),
                _ => None,
            })
            .unwrap_or(false);
        if multi
            || self
                .session_ui
                .approval_flows
                .get(approval_id)
                .is_some_and(QuestionFlow::can_submit_other)
        {
            self.continue_question_approval(approval_id, cx);
        }
    }

    pub(in crate::shell) fn continue_question_approval(
        &mut self,
        approval_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some((task_id, ApprovalPrompt::Questions { questions, .. })) =
            self.approval_prompt_by_id(approval_id, cx)
        else {
            return;
        };
        let Some(flow) = self.session_ui.approval_flows.get(approval_id) else {
            return;
        };
        let has_answer = flow
            .answers
            .get(&flow.index)
            .is_some_and(|answer| !answer.selected.is_empty() || !answer.other.trim().is_empty());
        if !has_answer || flow.submitting {
            return;
        }
        self.finish_or_advance_question_approval(approval_id, task_id, &questions, cx);
    }

    /// The answer row's single button (and the pager's forward arrow):
    /// skip while nothing is answered, otherwise continue or finish.
    pub(in crate::shell) fn run_question_action(
        &mut self,
        approval_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some((_, ApprovalPrompt::Questions { questions, .. })) =
            self.approval_prompt_by_id(approval_id, cx)
        else {
            return;
        };
        let Some(flow) = self.session_ui.approval_flows.get(approval_id) else {
            return;
        };
        match flow.action(questions.len()) {
            QuestionAction::Skip => self.skip_question_approval(approval_id, cx),
            QuestionAction::Next | QuestionAction::Submit => {
                self.continue_question_approval(approval_id, cx)
            }
        }
    }

    pub(in crate::shell) fn skip_question_approval(
        &mut self,
        approval_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some((task_id, ApprovalPrompt::Questions { questions, .. })) =
            self.approval_prompt_by_id(approval_id, cx)
        else {
            return;
        };
        let Some(flow) = self.session_ui.approval_flows.get_mut(approval_id) else {
            return;
        };
        if flow.submitting {
            return;
        }
        flow.skip();
        self.finish_or_advance_question_approval(approval_id, task_id, &questions, cx);
    }

    pub(in crate::shell) fn back_question_approval(
        &mut self,
        approval_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(flow) = self.session_ui.approval_flows.get(approval_id) else {
            return;
        };
        if flow.index > 0 && !flow.submitting {
            let from_index = flow.index;
            let to_index = from_index - 1;
            self.begin_approval_question_transition(approval_id, from_index, to_index, cx);
            if let Some(flow) = self.session_ui.approval_flows.get_mut(approval_id) {
                flow.change_question(to_index);
            }
            self.sync_approval_other_content(approval_id, cx);
            cx.notify();
        }
    }

    pub(in crate::shell) fn handle_active_approval_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let modifiers = event.keystroke.modifiers;
        let Some(tab_id) = self
            .inbox_panel
            .open
            .then(|| {
                self.inbox_question_keys_enabled(window, cx)
                    .then(|| self.inbox_card_tab())
                    .flatten()
            })
            .flatten()
            .or_else(|| {
                self.session_cards.active_card.filter(|id| {
                    self.is_edge()
                        && self
                            .card_surface(*id)
                            .is_some_and(|surface| surface.cover.is_none())
                })
            })
            .or_else(|| self.active_surface_tab().map(|tab| tab.id))
        else {
            return false;
        };
        let prompts = self.approvals_for_tab(tab_id, cx);
        let prompt = prompts
            .iter()
            .find(|prompt| {
                self.approval_focused_control(prompt.approval_id(), window)
                    .is_some()
            })
            .or_else(|| prompts.first())
            .cloned();
        let Some(prompt) = prompt else {
            return false;
        };
        let approval_id = prompt.approval_id().to_string();
        let focused = self.approval_focused_control(&approval_id, window);
        if matches!(prompt, ApprovalPrompt::Questions { .. })
            || self.session_ui.approval_submitting.contains(&approval_id)
        {
            return false;
        }
        let key = event.keystroke.key.to_lowercase();
        let text_input_focused =
            self.native_text_input_focused(window, cx) || self.fluid_text_input_focused(window, cx);
        let actions = prompt.card_actions();
        let revising = self
            .session_ui
            .approval_other_inputs
            .contains_key(&approval_id);
        // ⌘⏎ takes the primary action wherever no text field has the
        // keyboard; while changes are being written it is theirs.
        if !revising
            && actions.contains(&CardAction::Allow)
            && crate::approval_ui::primary_approval_shortcut(
                &key,
                modifiers.platform,
                modifiers.shift || modifiers.alt || modifiers.control,
                text_input_focused,
            )
        {
            self.run_card_action(&approval_id, CardAction::Allow, window, cx);
            return true;
        }
        // Esc only answers a card that has the keyboard, so it never takes
        // the key from a menu or the composer.
        if focused.is_some()
            && crate::approval_ui::deny_approval_shortcut(
                &key,
                modifiers.modified(),
                text_input_focused,
            )
        {
            if revising {
                self.close_external_write_revision(&approval_id, window, cx);
            } else {
                self.run_card_action(&approval_id, CardAction::Deny, window, cx);
            }
            return true;
        }
        if !crate::approval_ui::approval_shortcuts_enabled(
            text_input_focused
                || (focused.is_none()
                    && !(self.focus.is_focused(window)
                        || self.inbox_question_keys_enabled(window, cx))),
            modifiers.modified(),
        ) {
            return false;
        }
        match key.as_str() {
            "enter" | "return" | "space" => match focused.as_deref() {
                Some("revise-cancel") => {
                    self.close_external_write_revision(&approval_id, window, cx);
                    true
                }
                Some("revise-send") => {
                    let text = self
                        .session_ui
                        .approval_other_inputs
                        .get(&approval_id)
                        .map(|input| input.read(cx).content().to_owned())
                        .unwrap_or_default();
                    self.submit_external_write_revision(&approval_id, text, window, cx);
                    true
                }
                control => match control
                    .and_then(CardAction::from_control)
                    .filter(|action| actions.contains(action))
                {
                    Some(action) => {
                        self.run_card_action(&approval_id, action, window, cx);
                        true
                    }
                    None => false,
                },
            },
            "y" if actions.contains(&CardAction::Allow) && !revising => {
                self.run_card_action(&approval_id, CardAction::Allow, window, cx);
                true
            }
            "n" if actions.contains(&CardAction::Deny) => {
                self.run_card_action(&approval_id, CardAction::Deny, window, cx);
                true
            }
            _ => false,
        }
    }

    pub(in crate::shell) fn handle_question_approval_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab_id) = self
            .inbox_panel
            .open
            .then(|| {
                self.inbox_question_keys_enabled(window, cx)
                    .then(|| self.inbox_card_tab())
                    .flatten()
            })
            .flatten()
            .or_else(|| {
                self.session_cards.active_card.filter(|id| {
                    self.is_edge()
                        && self
                            .card_surface(*id)
                            .is_some_and(|surface| surface.cover.is_none())
                })
            })
            .or_else(|| self.active_surface_tab().map(|tab| tab.id))
        else {
            return false;
        };
        let Some(ApprovalPrompt::Questions {
            approval_id,
            questions,
            ..
        }) = self.active_approval_for_tab(tab_id, cx)
        else {
            return false;
        };
        let Some(flow) = self.session_ui.approval_flows.get(&approval_id) else {
            return false;
        };
        let question_index = flow.index.min(questions.len().saturating_sub(1));
        let Some(question) = questions.get(question_index) else {
            return false;
        };
        if flow.submitting {
            return false;
        }

        let key = event.keystroke.key.to_lowercase();
        let modifiers = event.keystroke.modifiers;
        let focused_control = self.approval_focused_control(&approval_id, window);
        if focused_control.as_deref() == Some("collapse")
            && !modifiers.modified()
            && matches!(key.as_str(), "enter" | "return" | "space")
        {
            self.toggle_question(&approval_id, cx);
            return true;
        }
        if self.session_ui.approval_collapsed.contains(&approval_id) {
            return false;
        }
        let option_count = question.options.len();
        // The original always enables a free-text Other row for agent
        // questions, so it participates in the same row cursor.
        let row_count = option_count + 1;
        let other_input = self
            .session_ui
            .approval_other_inputs
            .get(&approval_id)
            .cloned();
        let other_focused = other_input
            .as_ref()
            .is_some_and(|input| input.read(cx).focus_handle().is_focused(window));
        let composing = other_input
            .as_ref()
            .is_some_and(|input| input.read(cx).is_composing());
        let text_input_focused =
            self.native_text_input_focused(window, cx) || self.fluid_text_input_focused(window, cx);
        let panel_focused = focused_control.is_some() || other_focused;
        let focused_row = focused_control
            .as_deref()
            .and_then(|control| control.strip_prefix("row:"))
            .and_then(|row| row.parse::<usize>().ok());

        // 1–9 is document-wide in the original, but never steals input from a
        // text field or a modifier chord.
        if !text_input_focused
            && (panel_focused
                || self.focus.is_focused(window)
                || self.inbox_question_keys_enabled(window, cx))
            && !modifiers.modified()
        {
            if let Some(number) = key
                .strip_prefix("digit")
                .unwrap_or(&key)
                .parse::<usize>()
                .ok()
                .filter(|number| (1..=9).contains(number))
            {
                let row = number - 1;
                if row < option_count {
                    self.set_approval_active_row(&approval_id, question_index, Some(row), cx);
                    self.select_question_approval_option(
                        &approval_id,
                        question.options[row].label.clone(),
                        cx,
                    );
                    if !self.session_ui.approval_submitting.contains(&approval_id) {
                        self.focus_approval_row(&approval_id, row, window, cx);
                    }
                    return true;
                }
                if row == option_count {
                    self.set_approval_active_row(&approval_id, question_index, Some(row), cx);
                    if let Some(input) = other_input {
                        input.read(cx).focus_handle().focus(window, cx);
                    }
                    cx.notify();
                    return true;
                }
            }
        }

        if panel_focused
            && !text_input_focused
            && !modifiers.modified()
            && matches!(key.as_str(), "enter" | "return" | "space")
        {
            match focused_control.as_deref() {
                Some("back") => {
                    self.back_question_approval(&approval_id, cx);
                    return true;
                }
                Some("forward") => {
                    self.run_question_action(&approval_id, cx);
                    return true;
                }
                Some("skip") => {
                    self.skip_question_approval(&approval_id, cx);
                    return true;
                }
                Some("action") => {
                    self.continue_question_approval(&approval_id, cx);
                    return true;
                }
                _ => {}
            }
        }
        if panel_focused
            && question_continue_shortcut(&key, modifiers, question.multi_select, composing)
        {
            self.continue_question_approval(&approval_id, cx);
            return true;
        }
        if modifiers.modified() {
            return false;
        }

        // Caret movement remains native inside Other. Up/Down cross into the
        // option rows only at the document boundary.
        if other_focused {
            match key.as_str() {
                "up" | "arrowup"
                    if other_input
                        .as_ref()
                        .is_some_and(|input| !input.read(cx).caret_at_start()) =>
                {
                    return false;
                }
                "down" | "arrowdown"
                    if other_input
                        .as_ref()
                        .is_some_and(|input| !input.read(cx).caret_at_end()) =>
                {
                    return false;
                }
                "up" | "arrowup" | "down" | "arrowdown" => {}
                // Enter remains a newline. Secondary+Enter is already routed
                // by PromptInput to the same Continue command.
                _ => return false,
            }
            // The DOM original treats a focused textarea as the Other row
            // even when pointer hover never initialized the shared cursor.
            self.set_approval_active_row(&approval_id, question_index, Some(option_count), cx);
        } else if !crate::approval_ui::panel_navigation_enabled(
            focused_row.is_some(),
            text_input_focused,
            modifiers.alt || modifiers.shift,
        ) {
            return false;
        }
        if !other_focused
            && (modifiers.platform || modifiers.control)
            && !matches!(key.as_str(), "enter" | "return")
        {
            return false;
        }

        match key.as_str() {
            "left" | "arrowleft" if !other_focused => {
                if question_index > 0 {
                    self.back_question_approval(&approval_id, cx);
                    return true;
                }
            }
            "right" | "arrowright" if !other_focused => {
                self.skip_question_approval(&approval_id, cx);
                return true;
            }
            "up" | "arrowup" | "down" | "arrowdown" | "home" | "end" => {
                let (previous, next) = {
                    let Some(flow) = self.session_ui.approval_flows.get_mut(&approval_id) else {
                        return false;
                    };
                    let previous = flow.active_row;
                    flow.active_row = if other_focused {
                        Some(option_count)
                    } else {
                        focused_row
                    };
                    let next = match key.as_str() {
                        "up" | "arrowup" => flow.move_active_row(row_count, -1),
                        "down" | "arrowdown" => flow.move_active_row(row_count, 1),
                        "home" => flow.set_active_edge(row_count, false),
                        "end" => flow.set_active_edge(row_count, true),
                        _ => None,
                    };
                    flow.focused_row = next;
                    (previous, next)
                };
                self.begin_approval_hover_transition(
                    &approval_id,
                    question_index,
                    previous,
                    next,
                    cx,
                );
                if next == Some(option_count) {
                    if let Some(input) = other_input {
                        input.read(cx).focus_handle().focus(window, cx);
                    }
                } else if let Some(next) = next {
                    self.focus_approval_row(&approval_id, next, window, cx);
                }
                cx.notify();
                return true;
            }
            "enter" | "return"
                if question_continue_shortcut(
                    &key,
                    modifiers,
                    question.multi_select,
                    composing,
                ) =>
            {
                self.continue_question_approval(&approval_id, cx);
                return true;
            }
            "enter" | "return" | "space" if !modifiers.modified() => {
                match focused_control.as_deref() {
                    Some("back") => {
                        self.back_question_approval(&approval_id, cx);
                        return true;
                    }
                    Some("forward") => {
                        self.run_question_action(&approval_id, cx);
                        return true;
                    }
                    Some("skip") => {
                        self.skip_question_approval(&approval_id, cx);
                        return true;
                    }
                    Some("action") => {
                        self.continue_question_approval(&approval_id, cx);
                        return true;
                    }
                    _ => {}
                }
                let active = focused_row;
                if let Some(row) = active.filter(|row| *row < option_count) {
                    self.select_question_approval_option(
                        &approval_id,
                        question.options[row].label.clone(),
                        cx,
                    );
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    pub(in crate::shell) fn decide_mcp_approval(
        &mut self,
        approval_id: &str,
        decision: McpDecision,
        cx: &mut Context<Self>,
    ) {
        let Some((task_id, ApprovalPrompt::Mcp { .. })) =
            self.approval_prompt_by_id(approval_id, cx)
        else {
            return;
        };
        self.submit_approval_response(approval_id.to_string(), task_id, mcp_response(decision), cx);
    }

    pub(in crate::shell) fn decide_guarded_approval(
        &mut self,
        approval_id: &str,
        allow: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((task_id, ApprovalPrompt::Guarded { .. })) =
            self.approval_prompt_by_id(approval_id, cx)
        else {
            return;
        };
        let response = crate::approval_ui::tool_response(allow);
        self.submit_approval_response(approval_id.to_string(), task_id, response, cx);
    }

    /// Runs one of a decision card's footer buttons.
    pub(in crate::shell) fn run_card_action(
        &mut self,
        approval_id: &str,
        action: CardAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, prompt)) = self.approval_prompt_by_id(approval_id, cx) else {
            return;
        };
        if self.session_ui.approval_submitting.contains(approval_id)
            || !prompt.card_actions().contains(&action)
        {
            return;
        }
        match (&prompt, action) {
            (ApprovalPrompt::Mcp { .. }, action) => {
                if let Some(decision) = action.mcp_decision() {
                    self.decide_mcp_approval(approval_id, decision, cx);
                }
            }
            (ApprovalPrompt::Guarded { .. }, CardAction::RequestChanges) => {
                if self
                    .session_ui
                    .approval_other_inputs
                    .contains_key(approval_id)
                {
                    self.close_external_write_revision(approval_id, window, cx);
                } else {
                    self.open_external_write_revision(approval_id, window, cx);
                }
            }
            (ApprovalPrompt::Guarded { .. }, action) => {
                self.decide_guarded_approval(approval_id, action == CardAction::Allow, cx);
            }
            (ApprovalPrompt::Questions { .. }, _) => {}
        }
    }

    /// Opens the field where the owner says what to change in a held
    /// external write, inside its card, with the keyboard in it.
    fn open_external_write_revision(
        &mut self,
        approval_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = PromptInput::build(cx, CardText::RevisePlaceholder.text(self.locale()));
        let submit_shell = cx.weak_entity();
        let change_shell = cx.weak_entity();
        let submit_id = approval_id.to_owned();
        input.update(cx, |input, cx| {
            input.set_min_height(56.0, cx);
            input.set_on_change(move |_value, _window, cx| {
                // The send button follows whether anything is written.
                let _ = change_shell.update(cx, |_, cx| cx.notify());
            });
            input.set_on_submit(move |value, window, cx| {
                let value = value.to_owned();
                let _ = submit_shell.update(cx, |shell, cx| {
                    shell.submit_external_write_revision(&submit_id, value, window, cx);
                });
            });
        });
        window.focus(&input.read(cx).focus_handle(), cx);
        self.session_ui
            .approval_other_inputs
            .insert(approval_id.to_owned(), input);
        cx.notify();
    }

    pub(in crate::shell) fn close_external_write_revision(
        &mut self,
        approval_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .session_ui
            .approval_other_inputs
            .remove(approval_id)
            .is_some()
        {
            self.header_focus_handle(format!("approval:{approval_id}:revise"), cx)
                .focus(window, cx);
            cx.notify();
        }
    }

    /// Declines a held external write and sends what to change as the
    /// session's next message: the agent rewrites it and asks again.
    pub(in crate::shell) fn submit_external_write_revision(
        &mut self,
        approval_id: &str,
        instructions: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let instructions = instructions.trim().to_owned();
        if instructions.is_empty() {
            return;
        }
        let Some((
            task_id,
            ApprovalPrompt::Guarded {
                request: GuardedRequest::ExternalWrite(_),
                ..
            },
        )) = self.approval_prompt_by_id(approval_id, cx)
        else {
            return;
        };
        let response =
            crate::approval_ui::denied_response(crate::approval_ui::EXTERNAL_WRITE_REVISE_MESSAGE);
        self.submit_approval_response(approval_id.to_string(), task_id, response, cx);
        if !self.session_ui.approval_submitting.contains(approval_id) {
            return;
        }
        let Some(tab) = self.session_tab_for_task(task_id) else {
            return;
        };
        let draft = StoredPromptDraft::plain_text(instructions.clone(), self.now_millis());
        if !self.submit_prompt_draft(tab, draft, &[], cx) {
            // The session cannot take the message now: the composer holds it
            // for the owner to send.
            if let Some(composer) = self.composers.get(&tab).cloned() {
                composer.update(cx, |composer, cx| composer.set_content(instructions, cx));
                window.focus(&composer.read(cx).focus_handle(), cx);
            }
        }
    }

    fn session_tab_for_task(&self, task_id: TaskId) -> Option<TabId> {
        self.surface_tabs().into_iter().find_map(|tab| {
            matches!(
                tab.kind,
                TabKind::Session {
                    task_id: Some(candidate),
                    ..
                } if candidate == task_id
            )
            .then_some(tab.id)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_matching_pending_detail_can_supply_rules() {
        let mut detail: server_contract::ApprovalDetailResponse =
            serde_json::from_value(serde_json::json!({
                "status": {"status": "pending"},
                "request": {
                    "id": "first", "task_run_id": "00000000-0000-0000-0000-000000000001",
                    "tool_name": "Write", "tool_input": {},
                    "created_at": "2026-12-29T00:00:00Z", "timeout_at": "2026-12-29T01:00:00Z"
                }
            }))
            .unwrap();
        assert!(pending_rule_matches("first", detail.clone()).is_empty());
        let request = detail.request.as_mut().unwrap();
        for id in ["one", "two"] {
            request.rule_matches.push(server_contract::RuleMatch {
                plugin_id: "migration-guard".into(),
                version: "1.2.0".into(),
                sha256: "a".repeat(64),
                rule_id: id.into(),
                title: id.into(),
                reason: "Contains DROP".into(),
                target: "migrations/a.sql".into(),
                decision: server_contract::plugins::Decision::RequireApproval,
            });
        }
        let expected = request.rule_matches.clone();
        assert_eq!(pending_rule_matches("first", detail.clone()), expected);
        assert!(pending_rule_matches("second", detail.clone()).is_empty());
        detail.status = backend_protocol::ApprovalStatus::Approved;
        assert!(pending_rule_matches("first", detail).is_empty());
    }

    #[test]
    fn question_continue_waits_for_ime_confirmation() {
        for modifiers in [
            gpui::Modifiers {
                platform: true,
                ..Default::default()
            },
            gpui::Modifiers {
                control: true,
                ..Default::default()
            },
        ] {
            assert!(question_continue_shortcut("enter", modifiers, true, false));
            assert!(!question_continue_shortcut("enter", modifiers, true, true));
            assert!(!question_continue_shortcut(
                "enter", modifiers, false, false
            ));
            assert!(!question_continue_shortcut("space", modifiers, true, false));
            assert!(!question_continue_shortcut(
                "enter",
                gpui::Modifiers {
                    shift: true,
                    ..modifiers
                },
                true,
                false
            ));
        }
        assert!(!question_continue_shortcut(
            "enter",
            gpui::Modifiers::default(),
            true,
            false
        ));
    }
}
