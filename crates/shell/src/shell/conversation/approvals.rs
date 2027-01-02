//! Approval cards above the composer.
use super::*;
use crate::approval_ui::{time_left_text, CardAction, CardHeader, CardKind, CardText, PayloadKind};
use backend_protocol::TimeLeft;
use gpui::Stateful;

/// Window height the question card may not grow past: the title bar and a
/// margin stay visible above it, and the question scrolls inside.
const QUESTION_CHROME_HEIGHT: f32 = 156.0;
const QUESTION_MIN_BODY_HEIGHT: f32 = 160.0;
/// A session card has no window to measure; its question scrolls at this height.
const CARD_QUESTION_BODY_HEIGHT: f32 = 200.0;

pub(in crate::shell) fn question_body_max_height(viewport_height: Option<f32>) -> f32 {
    viewport_height.map_or(CARD_QUESTION_BODY_HEIGHT, |height| {
        (height - QUESTION_CHROME_HEIGHT).max(QUESTION_MIN_BODY_HEIGHT)
    })
}

/// Where an approval renders. A pending question takes the composer's place,
/// the way a reply box becomes the answer box; other approvals sit above it.
#[derive(Clone, Copy)]
enum ApprovalPlacement {
    AboveComposer,
    Composer { card: bool, body_max_height: f32 },
}

impl ChroShell {
    /// The question that replaces the composer: the tab's active approval,
    /// when it is a question.
    pub(in crate::shell) fn composer_question_id(&self, tab_id: TabId, cx: &App) -> Option<String> {
        match self.active_approval_for_tab(tab_id, cx)? {
            prompt @ ApprovalPrompt::Questions { .. } => Some(prompt.approval_id().to_owned()),
            _ => None,
        }
    }

    pub(in crate::shell) fn approval_panel(
        &self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // Keep the approval live in the transcript, but do not let a
        // decision release the agent until the user has resumed recording.
        if self.manual_control(self.task_id_for_tab(tab_id)?, cx) {
            return None;
        }
        let in_composer = self.composer_question_id(tab_id, cx);
        let panels = self
            .approvals_for_tab(tab_id, cx)
            .into_iter()
            .filter(|prompt| in_composer.as_deref() != Some(prompt.approval_id()))
            .filter_map(|prompt| self.approval_card(prompt, ApprovalPlacement::AboveComposer, cx))
            .map(|card| crate::shell::regions::probe_region("approval-card", card))
            .collect::<Vec<_>>();
        (!panels.is_empty()).then(|| div().children(panels).into_any_element())
    }

    pub(in crate::shell) fn composer_question(
        &self,
        tab_id: TabId,
        card: bool,
        viewport_height: Option<f32>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let id = self.composer_question_id(tab_id, cx)?;
        let prompt = self.approval_prompt_by_id(&id, cx)?.1;
        let placement = ApprovalPlacement::Composer {
            card,
            body_max_height: question_body_max_height(viewport_height),
        };
        self.approval_card(prompt, placement, cx)
            .map(|card| crate::shell::regions::probe_region("approval-card", card))
    }

    pub(in crate::shell) fn question_action_label(&self, action: QuestionAction) -> &'static str {
        let locale = self.locale();
        match action {
            QuestionAction::Skip => CardText::Skip.text(locale),
            QuestionAction::Next => CardText::Next.text(locale),
            QuestionAction::Submit => CardText::SendAnswer.text(locale),
        }
    }

    fn approval_card(
        &self,
        prompt: ApprovalPrompt,
        placement: ApprovalPlacement,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let locale = self.locale();
        let approval_id = prompt.approval_id().to_string();
        let submitting = self.session_ui.approval_submitting.contains(&approval_id);
        let error = self.session_ui.approval_errors.get(&approval_id).cloned();
        let shell = cx.weak_entity();

        let time_left = TimeLeftLabel {
            approval_id: approval_id.clone(),
            timeout_at: prompt.timeout_at(),
            locale,
        };
        let content = match prompt {
            ApprovalPrompt::Questions { questions, .. } => 'question: {
                let flow = self.session_ui.approval_flows.get(&approval_id)?;
                let index = flow.index.min(questions.len().saturating_sub(1));
                let question = questions.get(index)?;
                let action = flow.action(questions.len());
                let header = self.question_header(
                    &approval_id,
                    question,
                    time_left,
                    index,
                    questions.len(),
                    action,
                    submitting,
                    cx,
                );
                let card = div()
                    .w_full()
                    .min_w_0()
                    .debug_selector(|| "approval-question-card".into())
                    .child(header);
                if self.session_ui.approval_collapsed.contains(&approval_id) {
                    break 'question card.into_any_element();
                }
                let answer = flow.answers.get(&index).cloned().unwrap_or_default();
                let hovering_non_selected = flow.active_row.is_some_and(|row| {
                    if let Some(option) = question.options.get(row) {
                        !answer.selected.contains(&option.label)
                    } else {
                        row == question.options.len() && answer.other.trim().is_empty()
                    }
                });
                let selection_transition = self
                    .session_ui
                    .approval_selection_transitions
                    .get(&(approval_id.clone(), index))
                    .copied();
                let hover_background =
                    self.approval_hover_background(&approval_id, index, flow.active_row);
                let has_measured_hover = hover_background.is_some();
                let edge_card = self.is_edge()
                    && matches!(placement, ApprovalPlacement::Composer { card: true, .. });
                let mut rows = Vec::new();
                for (option_index, option) in question.options.iter().enumerate() {
                    let selected = answer.selected.contains(&option.label);
                    let boundary_transition = selection_transition
                        .filter(|transition| transition.gap_index == option_index);
                    let active = flow.active_row == Some(option_index);
                    let option_id = option.label.clone();
                    let click_id = approval_id.clone();
                    let click_shell = shell.clone();
                    let hover_id = approval_id.clone();
                    let hover_shell = shell.clone();
                    let measure_id = approval_id.clone();
                    let measure_shell = shell.clone();
                    let row_measurement = canvas(
                        move |bounds, _window, cx| {
                            let geometry = ApprovalRowGeometry {
                                top: f32::from(bounds.origin.y),
                                left: f32::from(bounds.origin.x),
                                width: f32::from(bounds.size.width),
                                height: f32::from(bounds.size.height),
                            };
                            let approval_id = measure_id.clone();
                            let shell = measure_shell.clone();
                            cx.defer(move |cx| {
                                let _ = shell.update(cx, |shell, cx| {
                                    shell.record_approval_row_geometry(
                                        approval_id,
                                        index,
                                        option_index,
                                        geometry,
                                        cx,
                                    );
                                });
                            });
                        },
                        |_bounds, _measurement, _window, _cx| {},
                    )
                    .absolute()
                    .inset_0();
                    rows.push(
                        div()
                            .id(SharedString::from(format!(
                                "approval-option-{approval_id}-{index}-{option_index}"
                            )))
                            .track_focus(&self.header_focus_handle(format!("approval:{approval_id}:row:{option_index}"), cx))
                            .focus_visible(|style| p::focus_ring_style(style).bg(p::hover()))
                            .relative()
                            .w_full()
                            .min_w_0()
                            .min_h(px(44.0))
                            .flex()
                            .items_center()
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(6.0))
                            .child(row_measurement)
                            .child(self.approval_control_measurement(format!("approval:{approval_id}:row:{option_index}"), cx))
                            .when(active && !selected && !has_measured_hover, |row| {
                                row.child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .rounded(px(6.0))
                                        .with_animation(
                                            SharedString::from(format!(
                                                "approval-hover-motion-{approval_id}-{index}-{option_index}"
                                            )),
                                            Animation::new(Duration::from_millis(80))
                                                .with_easing(framer_spring_no_bounce_progress),
                                            |bg, progress| {
                                                bg.bg(p::primary_alpha(0.09 * progress))
                                            },
                                        ),
                                )
                            })
                            .when_some(boundary_transition, |row, transition| {
                                let target_alpha = if hovering_non_selected { 0.072 } else { 0.09 };
                                row.child(approval_selection_boundary_background(
                                    &approval_id,
                                    index,
                                    transition,
                                    target_alpha,
                                ))
                            })
                            .when(!selected && !active && !has_measured_hover, |row| {
                                row.hover(|style| style.bg(p::hover()))
                            })
                            .when(submitting, |row| row.opacity(0.65).cursor_not_allowed())
                            .when(!submitting, |row| row.cursor_pointer())
                            .on_hover(move |hovered, _window, cx| {
                                if *hovered && !submitting {
                                    let _ = hover_shell.update(cx, |shell, cx| {
                                        shell.set_approval_active_row(
                                            &hover_id,
                                            index,
                                            Some(option_index),
                                            cx,
                                        );
                                    });
                                }
                            })
                            .on_click(move |event: &ClickEvent, window, cx| {
                                if event.standard_click() && !submitting {
                                    cx.stop_propagation();
                                    let option_id = option_id.clone();
                                    let _ = click_shell.update(cx, |shell, cx| {
                                        shell.header_focus_handle(format!("approval:{click_id}:row:{option_index}"), cx).focus(window, cx);
                                        shell.select_question_approval_option(&click_id, option_id, cx);
                                    });
                                }
                            })
                            .child({
                                let (label, recommended) =
                                    backend_protocol::split_recommended(&option.label);
                                // A single choice answers on click, which the
                                // chevron says; multiple choice checks a box.
                                let trailing = if question.multi_select {
                                    option_checkbox(selected).into_any_element()
                                } else {
                                    icon(
                                        "chevron-right",
                                        14.0,
                                        if active { p::text() } else { p::muted() },
                                    )
                                    .into_any_element()
                                };
                                question_option_content(
                                    option_index,
                                    selected,
                                    QuestionOptionText {
                                        label: label.to_owned(),
                                        recommended: recommended
                                            .then(|| self.text(T::QuestionRecommended).into()),
                                        description: option.description.clone(),
                                    },
                                    trailing,
                                )
                            })
                            .into_any_element(),
                    );
                }

                let footer = self.question_footer(
                    &approval_id,
                    question,
                    flow,
                    questions.len(),
                    submitting,
                    cx,
                );
                if let Some(input) = self.session_ui.approval_other_inputs.get(&approval_id) {
                    let other_active = flow.active_row == Some(question.options.len());
                    let other_index = question.options.len();
                    let other_selected = !answer.other.trim().is_empty();
                    let other_hover_id = approval_id.clone();
                    let other_hover_shell = shell.clone();
                    let other_click_id = approval_id.clone();
                    let other_click_shell = shell.clone();
                    let other_input = input.clone();
                    let other_measure_id = approval_id.clone();
                    let other_measure_shell = shell.clone();
                    let other_measurement = canvas(
                        move |bounds, _window, cx| {
                            let geometry = ApprovalRowGeometry {
                                top: f32::from(bounds.origin.y),
                                left: f32::from(bounds.origin.x),
                                width: f32::from(bounds.size.width),
                                height: f32::from(bounds.size.height),
                            };
                            let approval_id = other_measure_id.clone();
                            let shell = other_measure_shell.clone();
                            cx.defer(move |cx| {
                                let _ = shell.update(cx, |shell, cx| {
                                    shell.record_approval_row_geometry(
                                        approval_id,
                                        index,
                                        other_index,
                                        geometry,
                                        cx,
                                    );
                                });
                            });
                        },
                        |_bounds, _measurement, _window, _cx| {},
                    )
                    .absolute()
                    .inset_0();
                    rows.push(
                        input_chrome(input, cx)
                            .id(SharedString::from(format!(
                                "approval-other-{approval_id}-{index}"
                            )))
                            .tab_stop(false)
                            .relative()
                            .min_h(px(42.0))
                            .flex()
                            .items_start()
                            .gap(px(10.0))
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(6.0))
                            .child(other_measurement)
                            .child(self.approval_control_measurement(
                                format!("approval:{approval_id}:other"),
                                cx,
                            ))
                            .when(
                                other_active && !other_selected && !has_measured_hover,
                                |row| {
                                    row.child(
                                        div().absolute().inset_0().rounded(px(6.0)).with_animation(
                                            SharedString::from(format!(
                                                "approval-hover-motion-{approval_id}-{index}-other"
                                            )),
                                            Animation::new(Duration::from_millis(80))
                                                .with_easing(framer_spring_no_bounce_progress),
                                            |bg, progress| bg.bg(p::primary_alpha(0.09 * progress)),
                                        ),
                                    )
                                },
                            )
                            .when(!submitting, |row| row.cursor_text())
                            .on_hover(move |hovered, _window, cx| {
                                if *hovered && !submitting {
                                    let _ = other_hover_shell.update(cx, |shell, cx| {
                                        shell.set_approval_active_row(
                                            &other_hover_id,
                                            index,
                                            Some(other_index),
                                            cx,
                                        );
                                    });
                                }
                            })
                            .on_click(move |event: &ClickEvent, window, cx| {
                                if event.standard_click() && !submitting {
                                    cx.stop_propagation();
                                    let _ = other_click_shell.update(cx, |shell, cx| {
                                        shell.set_approval_active_row(
                                            &other_click_id,
                                            index,
                                            Some(other_index),
                                            cx,
                                        );
                                        other_input.read(cx).focus_handle().focus(window, cx);
                                    });
                                }
                            })
                            .child(
                                OptionKeycap::for_option(question.options.len(), false)
                                    .element()
                                    .mt(px(1.0)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(13.0))
                                    .child(AnyView::from(input.clone())),
                            )
                            .into_any_element(),
                    );
                }

                let rows_hover_id = approval_id.clone();
                let rows_hover_shell = shell.clone();
                let origin =
                    self.session_ui
                        .approval_row_geometries
                        .get(&(approval_id.clone(), index, 0));
                let rect_for = |row: usize| {
                    let origin = origin?;
                    let rect = self.session_ui.approval_row_geometries.get(&(
                        approval_id.clone(),
                        index,
                        row,
                    ))?;
                    Some([
                        rect.left - origin.left,
                        rect.top - origin.top,
                        rect.width,
                        rect.height,
                    ])
                };
                let selected_rows = question
                    .options
                    .iter()
                    .map(|option| answer.selected.contains(&option.label))
                    .chain(std::iter::once(!answer.other.trim().is_empty()))
                    .collect::<Vec<_>>();
                let selection_targets = crate::motion::selected_ranges(&selected_rows)
                    .into_iter()
                    .filter_map(|rows| {
                        let [left, top, width, _] = rect_for(rows.start)?;
                        let [_, last_top, _, last_height] = rect_for(rows.end - 1)?;
                        Some(crate::motion::SelectionTarget {
                            rows,
                            rect: [left, top, width, last_top + last_height - top],
                        })
                    })
                    .collect();
                let focus_rect =
                    flow.focused_row
                        .and_then(rect_for)
                        .map(|[left, top, width, height]| {
                            [left - 2.0, top - 2.0, width + 4.0, height + 4.0]
                        });
                let other_input = self.session_ui.approval_other_inputs.get(&approval_id);
                let other_hint = answer
                    .other
                    .is_empty()
                    .then(|| rect_for(question.options.len()))
                    .flatten();
                let rows_container = div()
                    .id(SharedString::from(format!(
                        "approval-rows-{approval_id}-{index}"
                    )))
                    .relative()
                    // Stretched across the question with its rows' padding
                    // hung outside it; `w_full` would undo the margins.
                    .mx(px(-9.0))
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .on_hover(move |hovered, _window, cx| {
                        if !*hovered {
                            let _ = rows_hover_shell.update(cx, |shell, cx| {
                                shell.set_approval_active_row(&rows_hover_id, index, None, cx);
                            });
                        }
                    })
                    .when_some(hover_background, |container, background| {
                        container.child(background)
                    })
                    .child(crate::motion::SelectionLayers {
                        id: "approval-selected-shapes".into(),
                        targets: selection_targets,
                        opacity: if hovering_non_selected { 0.8 } else { 1.0 },
                        color: p::primary_alpha(0.09),
                    })
                    .child(crate::motion::RectOverlay {
                        id: "approval-other-hint".into(),
                        rect: other_hint,
                        focus: other_input.map(|input| input.read(cx).focus_handle()),
                        fill: Some(p::card_bg()),
                        border: Some(p::card_border()),
                        motion: crate::motion::Motion::new(80, framer_spring_no_bounce_progress),
                        enter_ms: 80,
                        exit_ms: 80,
                    })
                    .child(crate::motion::RectOverlay {
                        id: "approval-focus-ring".into(),
                        rect: focus_rect,
                        focus: if flow.focused_row == Some(question.options.len()) {
                            other_input.map(|input| input.read(cx).focus_handle())
                        } else {
                            Some(self.focus.clone())
                        },
                        fill: None,
                        border: Some(p::blue()),
                        motion: crate::motion::Motion::new(80, framer_spring_no_bounce_progress),
                        enter_ms: 0,
                        exit_ms: 60,
                    })
                    .children(rows);
                let measure_id = approval_id.clone();
                let measure_shell = shell.clone();
                let measurement = canvas(
                    move |bounds, _window, cx| {
                        let measured_height = f32::from(bounds.size.height);
                        let approval_id = measure_id.clone();
                        let shell = measure_shell.clone();
                        cx.defer(move |cx| {
                            let _ = shell.update(cx, |shell, cx| {
                                shell.record_approval_question_height(
                                    approval_id,
                                    index,
                                    measured_height,
                                    cx,
                                );
                            });
                        });
                    },
                    |_bounds, _measurement, _window, _cx| {},
                )
                .absolute()
                .inset_0();
                let question_content = div()
                    .relative()
                    .w_full()
                    .min_w_0()
                    .px(px(16.0))
                    .pb(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(15.0))
                            .line_height(px(20.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(p::text())
                            .child(question.question.clone()),
                    )
                    .child(rows_container)
                    .child(measurement);
                let question_transition = self
                    .session_ui
                    .approval_question_transitions
                    .get(&approval_id)
                    .copied()
                    .filter(|transition| transition.to_index == index);
                let question_region = match question_transition {
                    Some(transition) => {
                        let region = div()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .h(px(transition.from_height))
                            .child(question_content);
                        if let Some(to_height) = transition.to_height.filter(|_| transition.started)
                        {
                            region
                                .with_animation(
                                    SharedString::from(format!(
                                        "approval-question-height-{approval_id}-{}",
                                        transition.generation
                                    )),
                                    Animation::new(Duration::from_millis(240)),
                                    move |region, progress| {
                                        region.h(px(approval_question_transition_height(
                                            transition.from_height,
                                            to_height,
                                            progress,
                                        )))
                                    },
                                )
                                .into_any_element()
                        } else {
                            region.into_any_element()
                        }
                    }
                    None => div()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .child(question_content)
                        .into_any_element(),
                };
                let body = if edge_card {
                    div()
                        .w_full()
                        .min_w_0()
                        .child(EdgeQuestionBody {
                            id: format!("edge-question-{approval_id}-{index}").into(),
                            content: question_region,
                        })
                        .into_any_element()
                } else {
                    div()
                        .id(SharedString::from(format!(
                            "approval-question-scroll-{approval_id}"
                        )))
                        .w_full()
                        .min_w_0()
                        .overflow_x_hidden()
                        .map(|body| match placement {
                            ApprovalPlacement::Composer {
                                body_max_height, ..
                            } => body.max_h(px(body_max_height)).overflow_y_scroll(),
                            ApprovalPlacement::AboveComposer => body,
                        })
                        .child(question_region)
                        .into_any_element()
                };
                card.child(body).child(footer).into_any_element()
            }
            prompt => self.decision_card(&prompt, time_left, submitting, cx)?,
        };

        // The host (conversation composer area or session card) owns the
        // horizontal inset so the card's edges line up with the composer. In
        // the composer's place the card takes the composer's frame.
        let in_composer = match placement {
            ApprovalPlacement::Composer { card, .. } => Some(card),
            ApprovalPlacement::AboveComposer => None,
        };
        Some(
            div()
                .flex_none()
                .w_full()
                .when(in_composer.is_none(), |slot| slot.pb(px(8.0)))
                .child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .rounded(px(if in_composer.is_some() { 16.0 } else { 12.0 }))
                        .border_1()
                        .border_color(p::card_border())
                        .bg(p::card_bg())
                        .when(in_composer == Some(false), |frame| frame.shadow_sm())
                        .when(submitting, |card| card.opacity(0.72))
                        .relative()
                        .child(
                            self.approval_control_measurement(
                                format!("approval:{approval_id}"),
                                cx,
                            ),
                        )
                        .child(content)
                        .when_some(error, |card, error| {
                            card.child(
                                div()
                                    .border_t_1()
                                    .border_color(p::card_border())
                                    .px(px(14.0))
                                    .py(px(8.0))
                                    .text_size(px(11.0))
                                    .text_color(p::deleted())
                                    .child(format!("{} {error}", self.text(T::McpApprovalFailed))),
                            )
                        }),
                )
                .into_any_element(),
        )
    }

    /// A command, tool, MCP or external-write approval: the shared header,
    /// the question and why, what it would run or post, and the footer.
    fn decision_card(
        &self,
        prompt: &ApprovalPrompt,
        time_left: TimeLeftLabel,
        submitting: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let locale = self.locale();
        let header = prompt.card_header()?;
        let approval_id = prompt.approval_id().to_owned();
        let payload_id = SharedString::from(format!("approval-payload-{approval_id}"));
        let revision = self
            .session_ui
            .approval_other_inputs
            .get(&approval_id)
            .cloned();
        let (title, reason, body) = match prompt {
            ApprovalPrompt::Questions { .. } => return None,
            ApprovalPrompt::Mcp { prompt: mcp, .. } => {
                let risks = crate::approval_ui::mcp_param_risks(&mcp.params);
                let body = (!mcp.params.is_empty()).then(|| {
                    ApprovalPayload {
                        id: payload_id,
                        locale,
                        attention: risks
                            .iter()
                            .map(|risk| Attention {
                                label: risk.label.clone(),
                                line: None,
                                row: risk.param,
                            })
                            .collect(),
                        body: PayloadBody::Arguments {
                            risky: risks.iter().map(|risk| risk.param).collect(),
                            params: mcp.params.clone(),
                        },
                    }
                    .into_any_element()
                });
                (mcp.message.clone(), None, body)
            }
            ApprovalPrompt::Guarded {
                request: GuardedRequest::ExternalWrite(write),
                ..
            } => {
                let automation = write
                    .automation_id
                    .and_then(|id| self.automations.store.automation(id))
                    .map(|automation| automation.name.as_str());
                (
                    write.title(locale),
                    Some(crate::approval_ui::ExternalWrite::reason(
                        locale, automation,
                    )),
                    Some(self.external_write_body(
                        &approval_id,
                        write,
                        revision.as_ref(),
                        submitting,
                        cx,
                    )),
                )
            }
            ApprovalPrompt::Guarded { request, .. } => {
                let spots = crate::approval_ui::risk_spots(request.body());
                let body = ApprovalPayload {
                    id: payload_id,
                    locale,
                    attention: spots
                        .iter()
                        .map(|spot| Attention {
                            label: spot.label.clone(),
                            line: Some(spot.line),
                            row: spot.line,
                        })
                        .collect(),
                    body: PayloadBody::Lines {
                        lines: request.body().lines().map(str::to_owned).collect(),
                        spots,
                    },
                }
                .into_any_element();
                (
                    request.title(locale),
                    request.reason().map(str::to_owned),
                    Some(body),
                )
            }
        };
        let footer = self.decision_footer(prompt, revision.is_some(), submitting, cx);
        Some(
            div()
                .w_full()
                .min_w_0()
                .debug_selector(|| "approval-decision-card".into())
                .child(card_header_row(&header, locale, time_left))
                .child(
                    div()
                        .px(px(16.0))
                        .pt(px(6.0))
                        .text_size(px(15.0))
                        .line_height(px(21.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(p::text())
                        .whitespace_normal()
                        .child(title),
                )
                .when_some(reason, |card, reason| {
                    card.child(
                        div()
                            .px(px(16.0))
                            .pt(px(2.0))
                            .text_size(px(12.5))
                            .line_height(px(18.0))
                            .text_color(p::muted())
                            .whitespace_normal()
                            .child(reason),
                    )
                })
                .when_some(self.backend(), |card, backend| {
                    card.child(ApprovalPolicy {
                        approval_id,
                        backend,
                        locale,
                    })
                })
                .when_some(body, |card, body| {
                    card.child(div().px(px(16.0)).pt(px(10.0)).min_w_0().child(body))
                })
                .child(footer)
                .into_any_element(),
        )
    }

    /// The footer every approval card shares: the Esc hint on the left and,
    /// right-aligned, deny, the kind's second action and the primary last.
    fn decision_footer(
        &self,
        prompt: &ApprovalPrompt,
        revising: bool,
        submitting: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let locale = self.locale();
        let approval_id = prompt.approval_id().to_owned();
        let buttons = prompt
            .card_actions()
            .into_iter()
            // The request for changes takes the primary's place while it is open.
            .filter(|action| !(revising && action.is_primary()))
            .map(|action| {
                let control = action.control();
                let key = format!("approval:{approval_id}:{control}");
                let id = approval_id.clone();
                let label = action.label(prompt, locale);
                let style = match action {
                    CardAction::Deny => ButtonStyle::Ghost,
                    CardAction::Allow => ButtonStyle::Primary,
                    CardAction::RequestChanges if revising => ButtonStyle::Pressed,
                    _ => ButtonStyle::Outline,
                };
                card_button(
                    SharedString::from(format!("approval-{control}-{approval_id}")),
                    style,
                    !submitting,
                )
                .track_focus(&self.header_focus_handle(key.clone(), cx))
                .child(self.approval_control_measurement(key, cx))
                .debug_selector(move || format!("approval-action-{control}"))
                .on_click(cx.surface_listener(move |shell, _event, window, cx| {
                    if !submitting {
                        shell.run_card_action(&id, action, window, cx);
                    }
                }))
                .when(action == CardAction::RequestChanges, |button| {
                    button.child(icon("pencil", 13.0, p::icon_fg()))
                })
                .child(label)
                .when(action.is_primary(), |button| {
                    button.child(shortcut_chip("⌘⏎", true))
                })
                .into_any_element()
            })
            .collect::<Vec<_>>();
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(16.0))
            .pt(px(12.0))
            .pb(px(14.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(11.5))
                    .text_color(p::muted())
                    .debug_selector(|| "approval-esc-hint".into())
                    .child(shortcut_chip("Esc", false))
                    .child(CardText::DenyHint.text(locale)),
            )
            .child(div().flex_1())
            .children(buttons)
            .into_any_element()
    }

    /// An external write's body: where it goes, the full text it posts as
    /// rendered and as Markdown, and the request for changes when open.
    fn external_write_body(
        &self,
        approval_id: &str,
        write: &crate::approval_ui::ExternalWrite,
        revision: Option<&Entity<PromptInput>>,
        submitting: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let locale = self.locale();
        let destination = div()
            .w_full()
            .min_w_0()
            .rounded(px(8.0))
            .border_1()
            .border_color(p::card_border())
            .debug_selector(|| "external-write-destination".into())
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .text_size(px(12.5))
                    .child(icon("send", 13.0, p::muted()))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(p::text())
                            .child(write.destination.clone()),
                    )
                    .child(div().flex_none().text_color(p::muted()).child("›"))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(p::muted())
                            .child(write.action.clone()),
                    ),
            )
            .when_some(write.requested_in(locale), |frame, requested| {
                frame.child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(12.0))
                        .py(px(7.0))
                        .border_t_1()
                        .border_color(p::card_border())
                        .text_size(px(12.0))
                        .text_color(p::muted())
                        .child(icon("messages-square", 13.0, p::muted()))
                        .child(div().min_w_0().truncate().child(requested)),
                )
            });
        let preview = ExternalWritePreview {
            id: SharedString::from(format!("external-write-preview-{approval_id}")),
            locale,
            contents: write.contents.clone(),
            characters: write.character_count(),
            rendered: self.markdown_body(APPROVAL_PREVIEW_TAB, &write.contents, cx),
            shell: cx.weak_entity(),
        };
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(destination)
            .child(preview)
            .when_some(revision, |body, input| {
                body.child(self.revision_box(approval_id, input, submitting, cx))
            })
            .into_any_element()
    }

    /// The inline request for changes: what to change, then send or cancel.
    fn revision_box(
        &self,
        approval_id: &str,
        input: &Entity<PromptInput>,
        submitting: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let locale = self.locale();
        let typed = !input.read(cx).content().trim().is_empty();
        let send_key = format!("approval:{approval_id}:revise-send");
        let cancel_key = format!("approval:{approval_id}:revise-cancel");
        let send_id = approval_id.to_owned();
        let cancel_id = approval_id.to_owned();
        let send_input = input.clone();
        div()
            .w_full()
            .min_w_0()
            .rounded(px(8.0))
            .border_1()
            .border_color(p::blue())
            .bg(p::card_bg())
            .debug_selector(|| "external-write-revision".into())
            .child(
                // The box's accent border already says the field has the
                // keyboard, so it takes no focus ring of its own.
                div()
                    .id(SharedString::from(format!(
                        "approval-revision-{approval_id}"
                    )))
                    .track_focus(&input.read(cx).focus_handle())
                    .tab_stop(false)
                    .relative()
                    .px(px(12.0))
                    .pt(px(10.0))
                    .text_size(px(13.0))
                    .cursor_text()
                    .child(
                        self.approval_control_measurement(
                            format!("approval:{approval_id}:other"),
                            cx,
                        ),
                    )
                    .child(AnyView::from(input.clone())),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(p::muted())
                            .child(CardText::ReviseHint.text(locale)),
                    )
                    .child(
                        card_button(
                            SharedString::from(format!("approval-revise-cancel-{approval_id}")),
                            ButtonStyle::Ghost,
                            !submitting,
                        )
                        .track_focus(&self.header_focus_handle(cancel_key.clone(), cx))
                        .child(self.approval_control_measurement(cancel_key, cx))
                        .debug_selector(|| "approval-revise-cancel".into())
                        .on_click(cx.surface_listener(move |shell, _event, window, cx| {
                            shell.close_external_write_revision(&cancel_id, window, cx);
                        }))
                        .child(CardText::Cancel.text(locale)),
                    )
                    .child(
                        card_button(
                            SharedString::from(format!("approval-revise-send-{approval_id}")),
                            ButtonStyle::Primary,
                            typed && !submitting,
                        )
                        .track_focus(&self.header_focus_handle(send_key.clone(), cx))
                        .child(self.approval_control_measurement(send_key, cx))
                        .debug_selector(|| "approval-revise-send".into())
                        .on_click(cx.surface_listener(move |shell, _event, window, cx| {
                            let text = send_input.read(cx).content().to_owned();
                            shell.submit_external_write_revision(&send_id, text, window, cx);
                        }))
                        .child(CardText::RequestChanges.text(locale))
                        .child(shortcut_chip("⌘⏎", true)),
                    ),
            )
            .into_any_element()
    }

    /// The question's own header and whether it takes one answer or several
    /// on the left; the time left, and with several questions a back arrow,
    /// the position, and a forward arrow on the right.
    #[allow(clippy::too_many_arguments)]
    fn question_header(
        &self,
        approval_id: &str,
        question: &crate::approval_ui::UserQuestion,
        time_left: TimeLeftLabel,
        index: usize,
        count: usize,
        action: QuestionAction,
        submitting: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let locale = self.locale();
        let shell = cx.weak_entity();
        let collapsed = self.session_ui.approval_collapsed.contains(approval_id);
        let mut arrow =
            |control: &'static str, glyph: &'static str, enabled: bool, tooltip: &'static str| {
                let shell = shell.clone();
                let id = approval_id.to_owned();
                let key = format!("approval:{approval_id}:{control}");
                div()
                    .id(SharedString::from(format!(
                        "approval-{control}-{approval_id}"
                    )))
                    .debug_selector(move || format!("approval-question-{control}"))
                    .track_focus(&self.header_focus_handle(key.clone(), cx))
                    .relative()
                    .child(self.approval_control_measurement(key, cx))
                    .focus_visible(|style| p::focus_ring_style(style).bg(p::hover()))
                    .flex_none()
                    .size(px(22.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.0))
                    .when(!enabled, |button| button.opacity(0.35))
                    .when(enabled, |button| {
                        button
                            .cursor_pointer()
                            .hover(|style| style.bg(p::hover()))
                            .on_click(move |_event, _window, cx| {
                                cx.stop_propagation();
                                let _ = shell.update(cx, |shell, cx| match control {
                                    "collapse" => shell.toggle_question(&id, cx),
                                    "back" => shell.back_question_approval(&id, cx),
                                    _ => shell.run_question_action(&id, cx),
                                });
                            })
                    })
                    .tooltip_text(cx, tooltip.to_owned(), ui_core::MOTION.tooltip_dense_delay)
                    .child(icon(glyph, 12.0, p::muted()))
            };
        let choice = if question.multi_select {
            CardText::MultipleChoice
        } else {
            CardText::SingleChoice
        };
        let id = approval_id.to_owned();
        div()
            .id(SharedString::from(format!("approval-header-{approval_id}")))
            .flex()
            .items_center()
            .gap(px(8.0))
            .min_h(px(36.0))
            .pl(px(16.0))
            .pr(px(10.0))
            .pt(px(10.0))
            .pb(px(2.0))
            .text_size(px(12.5))
            .text_color(p::muted())
            .when(collapsed, |row| {
                row.h(px(40.0)).py(px(0.0)).when(!submitting, |row| {
                    let shell = shell.clone();
                    row.cursor_pointer().on_click(move |_, _, cx| {
                        let _ = shell.update(cx, |shell, cx| shell.toggle_question(&id, cx));
                    })
                })
            })
            .when(!collapsed && !question.header.trim().is_empty(), |row| {
                row.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(p::text())
                        .child(question.header.clone()),
                )
            })
            .child(
                outline_badge(choice.text(locale))
                    .debug_selector(|| "approval-choice-badge".into()),
            )
            .child(div().flex_1().min_w_0().when(collapsed, |text| {
                text.truncate()
                    .text_color(p::text())
                    .child(question.question.clone())
            }))
            .child(time_left)
            .when(count > 1 && collapsed, |row| {
                row.child(div().flex_none().child(format!("{} / {count}", index + 1)))
            })
            .when(count > 1 && !collapsed, |row| {
                row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.0))
                        .child(arrow(
                            "back",
                            "chevron-left",
                            index > 0 && !submitting,
                            self.text(T::FeedbackComposeBack),
                        ))
                        .child(div().px(px(4.0)).child(format!("{} / {count}", index + 1)))
                        .child(arrow(
                            "forward",
                            "chevron-right",
                            index + 1 < count && !submitting,
                            self.question_action_label(action),
                        )),
                )
            })
            .child(arrow(
                "collapse",
                if collapsed {
                    "chevron-up"
                } else {
                    "chevron-down"
                },
                !submitting,
                if collapsed {
                    CardText::ExpandQuestion
                } else {
                    CardText::Collapse
                }
                .text(locale),
            ))
            .into_any_element()
    }

    /// The question's footer, for answering only: the number-key hint on
    /// the left; Skip, and for multiple choice or a typed answer the send
    /// button, on the right.
    fn question_footer(
        &self,
        approval_id: &str,
        question: &crate::approval_ui::UserQuestion,
        flow: &QuestionFlow,
        question_count: usize,
        submitting: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let locale = self.locale();
        let option_count = question.options.len().min(9);
        let skip_key = format!("approval:{approval_id}:skip");
        let skip_id = approval_id.to_owned();
        let send = flow.send_button(question, question_count);
        let hint = (option_count > 0).then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(5.0))
                .text_size(px(11.5))
                .text_color(p::muted())
                .debug_selector(|| "approval-question-hint".into())
                .child(shortcut_chip("1", false))
                .when(option_count > 1, |hint| {
                    hint.child(CardText::option_keys_range(locale))
                        .child(shortcut_chip(option_count.to_string(), false))
                })
                .child(CardText::option_keys(locale, question.multi_select))
        });
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(16.0))
            .py(px(10.0))
            .border_t_1()
            .border_color(p::card_border())
            .debug_selector(|| "approval-question-footer".into())
            .children(hint)
            .child(div().flex_1())
            .child(
                card_button(
                    SharedString::from(format!("approval-skip-{approval_id}")),
                    ButtonStyle::Outline,
                    !submitting,
                )
                .track_focus(&self.header_focus_handle(skip_key.clone(), cx))
                .child(self.approval_control_measurement(skip_key, cx))
                .debug_selector(|| "approval-question-skip".into())
                .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                    cx.stop_propagation();
                    if !submitting {
                        shell.skip_question_approval(&skip_id, cx);
                    }
                }))
                .child(CardText::Skip.text(locale)),
            )
            .when_some(send, |footer, send| {
                let key = format!("approval:{approval_id}:action");
                let id = approval_id.to_owned();
                footer.child(
                    card_button(
                        SharedString::from(format!("approval-action-{approval_id}")),
                        ButtonStyle::Primary,
                        send.enabled,
                    )
                    .track_focus(&self.header_focus_handle(key.clone(), cx))
                    .child(self.approval_control_measurement(key, cx))
                    .debug_selector(|| "approval-question-send".into())
                    .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                        cx.stop_propagation();
                        if send.enabled {
                            shell.continue_question_approval(&id, cx);
                        }
                    }))
                    .child(send.label(locale))
                    .child(shortcut_chip("⌘⏎", true)),
                )
            })
            .into_any_element()
    }
}

/// A synthetic tab whose Markdown layout state the external-write preview
/// uses, so it never touches a real tab's transcript.
const APPROVAL_PREVIEW_TAB: TabId =
    TabId(Uuid::from_u128(0x6170_7072_6f76_616c_7072_6576_6965_7700));

/// Line height of a payload line; rows are this tall when they do not wrap.
const PAYLOAD_LINE_HEIGHT: f32 = 20.0;
/// What the window keeps for the rest of the card and the composer when a
/// payload is expanded.
const PAYLOAD_EXPANDED_RESERVE: f32 = 320.0;
/// The external-write preview's height before it scrolls.
const PREVIEW_MAX_HEIGHT: f32 = 260.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonStyle {
    Ghost,
    Outline,
    Pressed,
    Primary,
}

/// One of a card's buttons, in the card's single button grammar.
fn card_button(id: SharedString, style: ButtonStyle, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .focus_visible(|style| p::focus_ring_style(style).bg(p::hover()))
        .relative()
        .flex_none()
        .h(px(30.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .px(px(12.0))
        .rounded(px(7.0))
        .text_size(px(12.5))
        .whitespace_nowrap()
        .map(|button| match style {
            ButtonStyle::Primary => button
                .bg(p::blue())
                .text_color(p::primary_foreground())
                .font_weight(gpui::FontWeight::SEMIBOLD),
            ButtonStyle::Outline => button
                .border_1()
                .border_color(p::border_strong())
                .bg(p::card_bg())
                .text_color(p::text()),
            ButtonStyle::Pressed => button
                .border_1()
                .border_color(p::border_strong())
                .bg(p::pressed())
                .text_color(p::text()),
            ButtonStyle::Ghost => button.text_color(p::text()),
        })
        .when(!enabled, |button| button.opacity(0.45).cursor_not_allowed())
        .when(enabled, move |button| {
            button.cursor_pointer().hover(move |hover| match style {
                ButtonStyle::Primary => hover.opacity(0.9),
                _ => hover.bg(p::hover()),
            })
        })
}

/// A key the card names: `⌘⏎` inside the primary button, `Esc` or an
/// option number beside a hint.
fn shortcut_chip(text: impl Into<SharedString>, on_primary: bool) -> Div {
    div()
        .flex_none()
        .h(px(18.0))
        .min_w(px(18.0))
        .px(px(4.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .border_1()
        .border_color(if on_primary {
            p::primary_foreground().opacity(0.4)
        } else {
            p::card_border()
        })
        .when(!on_primary, |chip| chip.bg(p::hover()))
        .text_size(px(10.5))
        .line_height(px(14.0))
        .text_color(if on_primary {
            p::primary_foreground()
        } else {
            p::muted()
        })
        .child(text.into())
}

/// A neutral, outlined note: which kind of choice, recommended.
fn outline_badge(text: &'static str) -> Div {
    div()
        .flex_none()
        .h(px(18.0))
        .px(px(6.0))
        .flex()
        .items_center()
        .rounded(px(5.0))
        .border_1()
        .border_color(p::card_border())
        .text_size(px(10.5))
        .line_height(px(16.0))
        .text_color(p::muted())
        .whitespace_nowrap()
        .child(text)
}

/// The header every approval card shares: kind icon, kind, what it acts
/// on, the risk badge, and the time left on the right.
fn card_header_row(header: &CardHeader, locale: Locale, time_left: TimeLeftLabel) -> AnyElement {
    let glyph = match header.kind {
        CardKind::Command => "terminal",
        CardKind::Tool => "code",
        CardKind::Mcp => "server",
        CardKind::ExternalWrite => "send",
    };
    let tint = if header.elevated {
        p::deleted()
    } else {
        p::icon_fg()
    };
    div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(7.0))
        .pl(px(16.0))
        .pr(px(14.0))
        .pt(px(14.0))
        .text_size(px(12.5))
        .text_color(p::muted())
        .debug_selector(|| "approval-card-header".into())
        .child(
            div()
                .flex_none()
                .size(px(22.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .border_1()
                .border_color(if header.elevated {
                    p::error_alpha(0.35)
                } else {
                    p::card_border()
                })
                .when(header.elevated, |chip| chip.bg(p::error_alpha(0.08)))
                .child(icon(glyph, 13.0, tint)),
        )
        .child(
            div()
                .flex_none()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(p::text())
                .child(header.kind.label(locale)),
        )
        .children(header.targets.iter().map(|target| {
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(7.0))
                .child(div().flex_none().child("·"))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(p::MONO_FONT)
                        .text_size(px(12.0))
                        .child(target.clone()),
                )
        }))
        .when(header.elevated, |row| {
            row.child(
                div()
                    .flex_none()
                    .h(px(18.0))
                    .px(px(6.0))
                    .flex()
                    .items_center()
                    .rounded(px(5.0))
                    .border_1()
                    .border_color(p::deleted())
                    .text_size(px(10.5))
                    .text_color(p::deleted())
                    .debug_selector(|| "approval-risk-badge".into())
                    .child(CardText::ElevatedRisk.text(locale)),
            )
        })
        .child(div().flex_1())
        .child(time_left)
        .into_any_element()
}

/// The square that ends a multiple-choice row: checked or empty.
fn option_checkbox(checked: bool) -> Div {
    div()
        .flex_none()
        .size(px(16.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .border_1()
        .border_color(if checked {
            p::blue()
        } else {
            p::border_strong()
        })
        .when(checked, |checkbox| checkbox.bg(p::blue()))
        .debug_selector(move || format!("approval-option-checkbox-{checked}"))
        .when(checked, |checkbox| {
            checkbox.child(icon("check", 11.0, p::primary_foreground()))
        })
}

#[derive(IntoElement)]
struct ApprovalPolicy {
    approval_id: String,
    backend: crate::services::backend::Backend,
    locale: Locale,
}

impl RenderOnce for ApprovalPolicy {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = SharedString::from(format!("policy-scroll-{}", self.approval_id));
        let state = ChroShell::approval_rule_matches(self.approval_id, self.backend, window, cx);
        let rules = state.read(cx);
        if rules.is_empty() {
            return div().into_any_element();
        }
        let amber = |a| gpui::Rgba { a, ..p::amber() };
        div()
            .id(id)
            .debug_selector(|| "approval-policy".into())
            .mx(px(16.0))
            .mt(px(8.0))
            .max_h(px(128.0))
            .overflow_y_scroll()
            .rounded(px(7.0))
            .border_1()
            .border_color(amber(0.4))
            .bg(amber(0.09))
            .text_size(px(12.0))
            .line_height(px(18.0))
            .whitespace_normal()
            .children(rules.iter().map(|rule| {
                let (title, reason) = CardText::policy_lines(self.locale, rule);
                div()
                    .px(px(10.0))
                    .py(px(8.0))
                    .flex()
                    .gap(px(6.0))
                    .child(div().pt(px(2.0)).child(crate::session_icons::render(
                        Some("shield"),
                        13.0,
                        p::amber(),
                    )))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(p::text())
                                    .child(title),
                            )
                            .child(div().text_color(p::muted()).child(reason)),
                    )
            }))
            .into_any_element()
    }
}

/// A chip over a payload: one risky spot, and the line it is on.
#[derive(Clone)]
struct Attention {
    label: String,
    /// The 0-based line it names, for commands; arguments name none.
    line: Option<usize>,
    /// The payload row a click scrolls to.
    row: usize,
}

/// What a payload box lists.
enum PayloadBody {
    /// A command or a tool's input, numbered line by line.
    Lines {
        lines: Vec<String>,
        spots: Vec<crate::approval_ui::RiskSpot>,
    },
    /// An MCP call's arguments, name beside value.
    Arguments {
        params: Vec<crate::approval_ui::McpParam>,
        risky: Vec<usize>,
    },
}

/// Whether a payload is expanded, and where it is scrolled. It lives as
/// long as the card is drawn.
#[derive(Clone)]
struct PayloadState {
    expanded: bool,
    scroll: ScrollHandle,
    /// Each row's top as last painted, for the chips to scroll to.
    row_tops: Rc<RefCell<Vec<f32>>>,
}

/// A command, tool input or MCP arguments, whole: the risky spots summed
/// up over it, scrolling both ways at a fixed height with long lines kept
/// on one line, and expanded to wrap them and grow with the window.
#[derive(IntoElement)]
struct ApprovalPayload {
    id: SharedString,
    locale: Locale,
    attention: Vec<Attention>,
    body: PayloadBody,
}

impl RenderOnce for ApprovalPayload {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| PayloadState {
            expanded: false,
            scroll: ScrollHandle::new(),
            row_tops: Rc::default(),
        });
        let PayloadState {
            expanded,
            scroll,
            row_tops,
        } = state.read(cx).clone();
        let max_height = if expanded {
            (f32::from(window.viewport_size().height) - PAYLOAD_EXPANDED_RESERVE)
                .max(crate::approval_ui::PAYLOAD_COLLAPSED_HEIGHT)
        } else {
            crate::approval_ui::PAYLOAD_COLLAPSED_HEIGHT
        };
        let locale = self.locale;
        let (extent, rows) = match self.body {
            PayloadBody::Lines { lines, spots } => (
                CardText::payload_extent(locale, PayloadKind::Lines, lines.len(), expanded),
                payload_lines(lines, &spots, expanded, &row_tops),
            ),
            PayloadBody::Arguments { params, risky } => (
                CardText::payload_extent(locale, PayloadKind::Arguments, params.len(), expanded),
                payload_arguments(params, &risky, expanded, &row_tops),
            ),
        };
        let attention = (!self.attention.is_empty()).then(|| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .pb(px(8.0))
                .debug_selector(|| "approval-attention".into())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .text_size(px(12.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(p::deleted())
                        .child(icon("triangle-alert", 13.0, p::deleted()))
                        .child(CardText::attention_summary(locale, self.attention.len())),
                )
                .children(self.attention.into_iter().enumerate().map(|(index, spot)| {
                    let scroll = scroll.clone();
                    let row_tops = row_tops.clone();
                    div()
                        .id(SharedString::from(format!("{}-attention-{index}", self.id)))
                        .debug_selector(move || format!("approval-attention-{index}"))
                        .flex_none()
                        .h(px(22.0))
                        .px(px(7.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .rounded(px(5.0))
                        .border_1()
                        .border_color(p::card_border())
                        .bg(p::card_bg())
                        .cursor_pointer()
                        .hover(|style| style.bg(p::hover()))
                        .on_click(move |_event, window, _cx| {
                            // The row's line start comes into view: its top
                            // at the box's top, scrolled back to the left.
                            let tops = row_tops.borrow();
                            if let (Some(first), Some(top)) = (tops.first(), tops.get(spot.row)) {
                                scroll.set_offset(point(px(0.0), px(first - top)));
                                window.refresh();
                            }
                        })
                        .child(
                            div()
                                .font_family(p::MONO_FONT)
                                .text_size(px(12.0))
                                .text_color(p::text())
                                .child(spot.label),
                        )
                        .when_some(spot.line, |chip, line| {
                            chip.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(p::muted())
                                    .child(CardText::line_number(locale, line + 1)),
                            )
                        })
                }))
        });
        let toggle_state = state.clone();
        div().w_full().min_w_0().children(attention).child(
            div()
                .w_full()
                .min_w_0()
                .rounded(px(8.0))
                .border_1()
                .border_color(p::card_border())
                .bg(p::surface_secondary())
                .overflow_hidden()
                .child(
                    div()
                        .id(SharedString::from(format!("{}-scroll", self.id)))
                        .debug_selector(|| "approval-payload-scroll".into())
                        .track_scroll(&scroll)
                        .w_full()
                        .min_w_0()
                        .max_h(px(max_height))
                        .py(px(6.0))
                        .flex()
                        .flex_col()
                        .map(|body| {
                            if expanded {
                                body.overflow_x_hidden().overflow_y_scroll()
                            } else {
                                body.items_start().overflow_scroll()
                            }
                        })
                        .font_family(p::MONO_FONT)
                        .text_size(px(12.0))
                        .line_height(px(PAYLOAD_LINE_HEIGHT))
                        .text_color(p::text())
                        .child(
                            // One column as wide as the longest row, so every
                            // row (and a risky row's tint) spans the whole
                            // width the box scrolls across.
                            div()
                                .flex()
                                .flex_col()
                                .map(|column| {
                                    if expanded {
                                        column.w_full()
                                    } else {
                                        column.flex_none().min_w_full()
                                    }
                                })
                                .children(rows),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .pl(px(12.0))
                        .pr(px(6.0))
                        .h(px(32.0))
                        .border_t_1()
                        .border_color(p::card_border())
                        .bg(p::card_bg())
                        .text_size(px(11.5))
                        .text_color(p::muted())
                        .child(div().flex_1().min_w_0().truncate().child(extent))
                        .child(
                            div()
                                .id(SharedString::from(format!("{}-toggle", self.id)))
                                .debug_selector(|| "approval-payload-toggle".into())
                                .flex_none()
                                .h(px(24.0))
                                .px(px(8.0))
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .rounded(px(5.0))
                                .text_color(p::text())
                                .cursor_pointer()
                                .hover(|style| style.bg(p::hover()))
                                .on_click(move |_event, _window, cx| {
                                    toggle_state.update(cx, |state, cx| {
                                        state.expanded = !state.expanded;
                                        cx.notify();
                                    });
                                })
                                .child(icon(
                                    if expanded { "minimize-2" } else { "maximize-2" },
                                    12.0,
                                    p::icon_fg(),
                                ))
                                .child(if expanded {
                                    CardText::Collapse.text(locale)
                                } else {
                                    CardText::ExpandAll.text(locale)
                                }),
                        ),
                ),
        )
    }
}

/// A payload row's frame: as wide as the payload's column, one line tall
/// unless it wraps, tinted when it holds a risky spot. Rows never shrink to
/// fit the box: the box scrolls instead. Each row records its painted top
/// for the attention chips.
fn payload_row(risky: bool, index: usize, row_tops: &Rc<RefCell<Vec<f32>>>) -> Div {
    let tops = row_tops.clone();
    div()
        .relative()
        .flex_none()
        .flex()
        .items_start()
        .min_h(px(PAYLOAD_LINE_HEIGHT))
        .px(px(12.0))
        .when(risky, |row| row.bg(p::error_alpha(0.07)))
        .child(
            canvas(
                move |bounds, _window, _cx| {
                    let mut tops = tops.borrow_mut();
                    if tops.len() <= index {
                        tops.resize(index + 1, 0.0);
                    }
                    tops[index] = f32::from(bounds.origin.y);
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
}

/// A payload's text: one line kept whole and scrolled to, or wrapped.
fn payload_text(text: impl IntoElement, expanded: bool) -> Div {
    div()
        .map(|cell| {
            if expanded {
                cell.flex_1().min_w_0().whitespace_normal()
            } else {
                cell.flex_none().whitespace_nowrap()
            }
        })
        .child(text)
}

fn payload_lines(
    lines: Vec<String>,
    spots: &[crate::approval_ui::RiskSpot],
    expanded: bool,
    row_tops: &Rc<RefCell<Vec<f32>>>,
) -> Vec<AnyElement> {
    let gutter = (lines.len().max(1).ilog10() as f32 + 1.0) * 8.0 + 12.0;
    lines
        .into_iter()
        .enumerate()
        .map(|(line, content)| {
            let marks = spots
                .iter()
                .filter(|spot| spot.line == line)
                .map(|spot| {
                    (
                        spot.range.clone(),
                        HighlightStyle {
                            color: Some(p::deleted().into()),
                            underline: Some(gpui::UnderlineStyle {
                                thickness: px(1.0),
                                color: Some(p::deleted().into()),
                                wavy: false,
                            }),
                            ..Default::default()
                        },
                    )
                })
                .collect::<Vec<_>>();
            let risky = !marks.is_empty();
            // An empty line still takes its height.
            let text = StyledText::new(if content.is_empty() {
                " ".to_owned()
            } else {
                content
            })
            .with_highlights(marks);
            payload_row(risky, line, row_tops)
                .debug_selector(move || format!("approval-payload-line-{line}"))
                .child(
                    div()
                        .flex_none()
                        .w(px(gutter))
                        .pr(px(12.0))
                        .flex()
                        .justify_end()
                        .text_color(p::muted())
                        .child((line + 1).to_string()),
                )
                .child(
                    payload_text(text, expanded)
                        .debug_selector(move || format!("approval-payload-text-{line}")),
                )
                .into_any_element()
        })
        .collect()
}

fn payload_arguments(
    params: Vec<crate::approval_ui::McpParam>,
    risky: &[usize],
    expanded: bool,
    row_tops: &Rc<RefCell<Vec<f32>>>,
) -> Vec<AnyElement> {
    params
        .into_iter()
        .enumerate()
        .map(|(index, param)| {
            let flagged = risky.contains(&index);
            payload_row(false, index, row_tops)
                .py(px(3.0))
                .debug_selector(move || format!("approval-payload-argument-{index}"))
                .child(
                    div()
                        .flex_none()
                        .w(px(120.0))
                        .pr(px(12.0))
                        .truncate()
                        .text_color(p::muted())
                        .child(param.label),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .map(|cell| {
                            if expanded {
                                cell.flex_1().min_w_0()
                            } else {
                                cell.flex_none()
                            }
                        })
                        .when(flagged, |cell| cell.text_color(p::deleted()))
                        .children(param.value.lines().map(|line| {
                            let line = if line.is_empty() { " " } else { line };
                            payload_text(
                                div()
                                    .when(flagged, |text| text.underline())
                                    .child(line.to_owned()),
                                expanded,
                            )
                        })),
                )
                .into_any_element()
        })
        .collect()
}

/// The external write's full text: rendered as it will read, or as the
/// Markdown it is sent as, with its length and a copy button.
#[derive(IntoElement)]
struct ExternalWritePreview {
    id: SharedString,
    locale: Locale,
    contents: String,
    characters: usize,
    rendered: AnyElement,
    shell: WeakEntity<ChroShell>,
}

impl RenderOnce for ExternalWritePreview {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let markdown = window.use_keyed_state(self.id.clone(), cx, |_, _| false);
        let showing_markdown = *markdown.read(cx);
        let locale = self.locale;
        let segment = |raw: bool, label: &'static str| {
            let state = markdown.clone();
            let active = raw == showing_markdown;
            div()
                .id(SharedString::from(format!(
                    "{}-{}",
                    self.id,
                    if raw { "markdown" } else { "rendered" }
                )))
                .debug_selector(move || {
                    format!(
                        "external-write-view-{}",
                        if raw { "markdown" } else { "preview" }
                    )
                })
                .h(px(24.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .rounded(px(5.0))
                .text_size(px(12.0))
                .when(active, |segment| {
                    segment
                        .bg(p::card_bg())
                        .shadow(p::raised_shadows())
                        .text_color(p::text())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                })
                .when(!active, |segment| {
                    segment
                        .text_color(p::muted())
                        .cursor_pointer()
                        .hover(|style| style.text_color(p::text()))
                })
                .on_click(move |_event, _window, cx| {
                    state.update(cx, |showing, cx| {
                        *showing = raw;
                        cx.notify();
                    });
                })
                .child(label)
        };
        let contents = self.contents.clone();
        let shell = self.shell.clone();
        let body = if showing_markdown {
            div()
                .w_full()
                .min_w_0()
                .font_family(p::MONO_FONT)
                .text_size(px(12.0))
                .line_height(px(PAYLOAD_LINE_HEIGHT))
                .text_color(p::text())
                .debug_selector(|| "external-write-markdown".into())
                .children(self.contents.lines().map(|line| {
                    div()
                        .w_full()
                        .min_w_0()
                        .min_h(px(PAYLOAD_LINE_HEIGHT))
                        .whitespace_normal()
                        .child(line.to_owned())
                }))
                .into_any_element()
        } else {
            div()
                .w_full()
                .min_w_0()
                .debug_selector(|| "external-write-rendered".into())
                .child(self.rendered)
                .into_any_element()
        };
        div()
            .w_full()
            .min_w_0()
            .rounded(px(8.0))
            .border_1()
            .border_color(p::card_border())
            .overflow_hidden()
            .debug_selector(|| "external-write-preview".into())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .pl(px(6.0))
                    .pr(px(6.0))
                    .py(px(5.0))
                    .border_b_1()
                    .border_color(p::card_border())
                    .bg(p::surface_secondary())
                    .text_size(px(11.5))
                    .text_color(p::muted())
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .gap(px(2.0))
                            .p(px(2.0))
                            .rounded(px(7.0))
                            .bg(p::hover())
                            .child(segment(false, CardText::Preview.text(locale)))
                            .child(segment(true, CardText::Markdown.text(locale))),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(CardText::PostedInFull.text(locale)),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_none()
                            .debug_selector(|| "external-write-characters".into())
                            .child(CardText::character_count(locale, self.characters)),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("{}-copy", self.id)))
                            .debug_selector(|| "external-write-copy".into())
                            .flex_none()
                            .size(px(24.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .hover(|style| style.bg(p::hover()))
                            .tooltip_text_for(
                                self.shell.clone(),
                                CardText::Copy.text(locale).to_owned(),
                                ui_core::MOTION.tooltip_dense_delay,
                            )
                            .on_click(move |_event, _window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(contents.clone()));
                                let _ = shell.update(cx, |shell, cx| {
                                    let copied = shell.text(T::Copied).to_owned();
                                    shell.show_toast(copied, false, cx);
                                });
                            })
                            .child(icon("copy", 13.0, p::icon_fg())),
                    ),
            )
            .child(
                div()
                    .id(SharedString::from(format!("{}-body", self.id)))
                    .debug_selector(|| "external-write-preview-scroll".into())
                    .w_full()
                    .min_w_0()
                    .max_h(px(PREVIEW_MAX_HEIGHT))
                    .overflow_x_hidden()
                    .overflow_y_scroll()
                    .px(px(14.0))
                    .py(px(12.0))
                    .child(body),
            )
    }
}

/// How long the agent still waits for the answer. It keeps itself current,
/// redrawing its view only when the minute it reads changes.
#[derive(IntoElement)]
struct TimeLeftLabel {
    approval_id: String,
    timeout_at: chrono::DateTime<chrono::Utc>,
    locale: Locale,
}

/// Notifies the view around a [`TimeLeftLabel`] each time its reading
/// changes, and stops once it no longer does.
struct TimeLeftTicker {
    _task: Task<()>,
}

impl TimeLeftTicker {
    fn new(timeout_at: chrono::DateTime<chrono::Utc>, cx: &mut Context<Self>) -> Self {
        let clock = ShellHost::clock(cx);
        Self {
            _task: cx.spawn(async move |this, cx| {
                while let Some(wait) =
                    TimeLeft::next_change(timeout_at, crate::shell::host::utc_now(&*clock))
                {
                    cx.background_executor().timer(wait).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        return;
                    }
                }
            }),
        }
    }
}

impl RenderOnce for TimeLeftLabel {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let timeout_at = self.timeout_at;
        window.use_keyed_state(
            SharedString::from(format!("approval-time-left-{}", self.approval_id)),
            cx,
            |_, cx| TimeLeftTicker::new(timeout_at, cx),
        );
        let now = crate::shell::host::utc_now(&*ShellHost::clock(cx));
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.0))
            .text_size(px(11.5))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(p::muted())
            .child(icon("clock", 11.0, p::muted()))
            .child(time_left_text(
                self.locale,
                TimeLeft::until(timeout_at, now),
            ))
    }
}

/// Line height of an option label. The keycap and the trailing arrow are
/// this tall and sit on the label's first line, so a label that wraps keeps
/// them beside its start.
const OPTION_LINE_HEIGHT: f32 = 20.0;

/// The square that leads an option row: its 1-based number, the key that
/// picks it, outlined in the accent once the option is selected.
struct OptionKeycap {
    text: SharedString,
    selected: bool,
}

impl OptionKeycap {
    fn for_option(option_index: usize, selected: bool) -> Self {
        Self {
            text: (option_index + 1).to_string().into(),
            selected,
        }
    }

    fn element(self) -> Div {
        let color = if self.selected { p::blue() } else { p::muted() };
        div()
            .flex_none()
            .size(px(OPTION_LINE_HEIGHT))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.0))
            .border_1()
            .border_color(if self.selected {
                p::blue()
            } else {
                p::card_border()
            })
            .text_size(px(10.5))
            .text_color(color)
            .child(self.text)
    }
}

/// What an option row says: its label, an optional recommended chip and
/// its description.
struct QuestionOptionText {
    label: String,
    recommended: Option<SharedString>,
    description: String,
}

/// The recommended chip beside an option label. Neutral and shaped like
/// the row's keycap, so it reads as a note on the option rather than as a
/// status color or a call to action.
fn recommended_chip(text: SharedString) -> Div {
    div()
        .flex_none()
        .h(px(18.0))
        .px(px(6.0))
        .flex()
        .items_center()
        .rounded(px(5.0))
        .border_1()
        .border_color(p::card_border())
        .bg(p::hover())
        .text_size(px(10.5))
        .line_height(px(16.0))
        .text_color(p::muted())
        .whitespace_nowrap()
        .child(text)
}

/// One option row's content: keycap, text and a trailing slot. GPUI measures
/// a text's min-content width as its whole unwrapped line, so every box on
/// the way down to the text may shrink to zero (`min_w_0`); otherwise a long
/// label or description keeps its one-line width and runs out of the row,
/// its hover fill and the card.
fn question_option_content(
    option_index: usize,
    selected: bool,
    text: QuestionOptionText,
    trailing: AnyElement,
) -> Div {
    let QuestionOptionText {
        label,
        recommended,
        description,
    } = text;
    let label_line = div()
        .w_full()
        .min_w_0()
        .flex()
        .items_start()
        .gap(px(6.0))
        .child(
            div()
                .min_w_0()
                .whitespace_normal()
                .text_size(px(13.0))
                .line_height(px(OPTION_LINE_HEIGHT))
                .text_color(p::text())
                .debug_selector(|| format!("approval-option-label-{option_index}"))
                .child(label),
        )
        .when_some(recommended, |line, text| {
            // Centered on the label's first line.
            line.child(
                recommended_chip(text)
                    .mt(px((OPTION_LINE_HEIGHT - 18.0) / 2.0))
                    .debug_selector(|| format!("approval-option-recommended-{option_index}")),
            )
        });
    div()
        .w_full()
        .min_w_0()
        .flex()
        .items_start()
        .gap(px(10.0))
        .debug_selector(|| format!("approval-option-content-{option_index}"))
        .child(
            OptionKeycap::for_option(option_index, selected)
                .element()
                .debug_selector(|| format!("approval-option-keycap-{option_index}")),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(label_line)
                .when(!description.is_empty(), |column| {
                    column.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(11.5))
                            .line_height(px(16.0))
                            .text_color(p::muted())
                            .debug_selector(|| {
                                format!("approval-option-description-{option_index}")
                            })
                            .child(description),
                    )
                }),
        )
        .child(
            div()
                .flex_none()
                .w(px(22.0))
                .h(px(OPTION_LINE_HEIGHT))
                .debug_selector(|| format!("approval-option-trailing-{option_index}"))
                .flex()
                .items_center()
                .justify_center()
                .child(trailing),
        )
}

// Keep the header and answer controls outside the scrolling viewport. The
// scroll state belongs to one step, so Next starts at the first line.
#[derive(IntoElement)]
struct EdgeQuestionBody {
    id: SharedString,
    content: AnyElement,
}

impl RenderOnce for EdgeQuestionBody {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scroll = window
            .use_keyed_state(self.id.clone(), cx, |_, _| ScrollHandle::new())
            .read(cx)
            .clone();
        let height = super::super::edge::session_panel_height_for(
            window.viewport_size().height.into(),
            true,
        );
        edge_question_viewport(self.id, self.content, height, scroll)
    }
}

fn edge_question_viewport(
    id: SharedString,
    content: AnyElement,
    panel_height: f32,
    scroll: ScrollHandle,
) -> impl IntoElement {
    // Reserve about 220 px for card controls and 200 px for the transcript.
    // On short screens keep the options scrollable below the header.
    let max_height = (panel_height - 420.0)
        .clamp(120.0, 216.0)
        .min((panel_height - 80.0).max(40.0));
    div()
        .relative()
        .w_full()
        .min_w_0()
        .border_t_1()
        .border_color(p::card_border())
        .child(
            div()
                .id(id)
                .w_full()
                .min_w_0()
                .max_h(px(max_height))
                .overflow_x_hidden()
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .child(div().w_full().min_w_0().py(px(10.0)).child(content)),
        )
        .child(super::super::render::scroll_handle_scrollbar(
            "edge-question-scrollbar",
            scroll,
        ))
}

#[cfg(test)]
mod edge_question_tests {
    use super::*;
    use std::rc::Rc;

    struct QuestionFixture {
        scroll: ScrollHandle,
        panel_height: f32,
    }

    impl Render for QuestionFixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let content = div()
                .child(div().h(px(120.0)).child("質問".repeat(60)))
                .children((1..=8).map(|n| div().h(px(60.0)).child(format!("選択肢 {n}"))));
            div()
                .w(px(550.0))
                .child(div().h(px(36.0)).child("切断の続き"))
                .child(edge_question_viewport(
                    "test-question".into(),
                    content.into_any_element(),
                    self.panel_height,
                    self.scroll.clone(),
                ))
                .child(div().h(px(42.0)).child("送信"))
        }
    }

    #[gpui::test]
    fn edge_question_scrolls_from_first_line_to_last_option(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let _edge = crate::shell::test_host::open_edge_window(clock, cx);
        for (panel_height, expected_height) in [
            (760.0, 216.0),
            (640.0, 216.0),
            (600.0, 180.0),
            (420.0, 120.0),
            (100.0, 40.0),
        ] {
            let scroll = ScrollHandle::new();
            let window = cx.update(|cx| {
                cx.open_window(gpui::WindowOptions::default(), |_, cx| {
                    cx.new(|_| QuestionFixture {
                        scroll: scroll.clone(),
                        panel_height,
                    })
                })
                .unwrap()
            });
            cx.run_until_parked();
            assert_eq!(scroll.offset().y, px(0.0));
            assert_eq!(scroll.bounds().size.height, px(expected_height));
            assert_eq!(scroll.max_offset().y, px(620.0 - expected_height));
            scroll.set_offset(point(px(0.0), px(-1000.0)));
            window.update(cx, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
            assert_eq!(-scroll.offset().y + scroll.bounds().size.height, px(620.0));
        }
    }
}

/// A question whose options are longer than the card is wide wraps them
/// inside each row, its hover fill and the card, wherever it is shown.
#[cfg(test)]
mod question_card_layout_tests {
    use super::*;
    use crate::shell::test_host::{open_fixture_project, open_window};
    use std::rc::Rc;

    const LONG_LABEL: &str =
        "LobeHub / mcpservers.org / mcp.so / Smithery / Glama にも登録を進める (Recommended)";
    const LONG_DESCRIPTION: &str = "既存の公開リポジトリと同じ MCP レジストリ被リンク導線を作り、あわせて日次の参照元統計ページも追加する";
    const URL_LABEL: &str =
        "https://registry.modelcontextprotocol.io/v0/servers/io.github.example/registry-backlinks";

    fn bounds(cx: &mut gpui::VisualTestContext, selector: String) -> Bounds<Pixels> {
        let selector: &'static str = Box::leak(selector.into_boxed_str());
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is drawn"))
    }

    fn contains(outer: Bounds<Pixels>, inner: Bounds<Pixels>) -> bool {
        inner.left() >= outer.left()
            && inner.right() <= outer.right()
            && inner.top() >= outer.top()
            && inner.bottom() <= outer.bottom()
    }

    /// The parts of option `index`, checked against each other and `card`.
    fn assert_option_wraps_inside(
        cx: &mut gpui::VisualTestContext,
        index: usize,
        card: Bounds<Pixels>,
        recommended: bool,
    ) {
        let content = bounds(cx, format!("approval-option-content-{index}"));
        let keycap = bounds(cx, format!("approval-option-keycap-{index}"));
        let label = bounds(cx, format!("approval-option-label-{index}"));
        let description = bounds(cx, format!("approval-option-description-{index}"));
        let trailing = bounds(cx, format!("approval-option-trailing-{index}"));
        assert!(
            content.left() >= card.left() && content.right() <= card.right(),
            "option {index} {content:?} stays inside the card {card:?}"
        );
        for (name, part) in [
            ("keycap", keycap),
            ("label", label),
            ("description", description),
            ("arrow", trailing),
        ] {
            assert!(
                contains(content, part),
                "option {index} {name} {part:?} stays inside its row {content:?}"
            );
        }
        let text_right = if recommended {
            let chip = bounds(cx, format!("approval-option-recommended-{index}"));
            assert!(
                contains(content, chip),
                "the chip {chip:?} stays in the row"
            );
            assert!(label.right() <= chip.left(), "the chip follows the label");
            assert!(
                chip.right() <= trailing.left(),
                "the chip ends before the arrow"
            );
            assert_eq!(
                chip.center().y,
                label.top() + px(OPTION_LINE_HEIGHT / 2.0),
                "the chip is centered on the label's first line"
            );
            chip.right()
        } else {
            label.right()
        };
        assert!(
            text_right <= trailing.left(),
            "the label ends before the arrow"
        );
        assert!(
            description.right() <= trailing.left(),
            "the description {description:?} ends before the arrow {trailing:?}"
        );
        assert!(
            label.size.height >= px(OPTION_LINE_HEIGHT * 2.0),
            "option {index}'s label wraps onto more lines: {label:?}"
        );
        assert!(
            description.size.height >= px(32.0),
            "option {index}'s description wraps onto more lines: {description:?}"
        );
        assert_eq!(
            keycap.top(),
            label.top(),
            "the keycap sits on the first line"
        );
        assert_eq!(
            trailing.top(),
            label.top(),
            "the arrow sits on the first line"
        );
    }

    #[gpui::test]
    fn long_options_wrap_inside_the_composer_question(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        cx.simulate_resize(gpui::size(px(760.0), px(820.0)));
        let project = open_fixture_project(&shell, cx);
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..10 {
                let tick = Duration::from_millis(50);
                clock.advance(tick);
                cx.executor().advance_clock(tick);
                cx.update(|_, cx| {
                    shell.update(cx, |shell, cx| {
                        if let Some(feed) = shell.feed.take() {
                            shell.apply_ui_feed(feed, cx);
                        }
                    })
                });
                cx.run_until_parked();
            }
        };
        let (task_id, tab) = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let now = shell.utc_now();
                let mut task = crate::shell::session::optimistic_new_task_row(
                    TabId(Uuid::new_v4()),
                    project,
                    "Registry".into(),
                    now,
                );
                task.status = backend_protocol::TaskStatus::InProgress;
                shell.api.publish_tasks(vec![task.clone()]);
                let feed = shell.feed.take().unwrap();
                shell.apply_ui_feed(feed, cx);
                shell.open_session(task.id, task.title.clone(), cx);
                let tab = shell
                    .workspace
                    .layout
                    .tabs()
                    .into_iter()
                    .find(|tab| {
                        matches!(tab.kind, TabKind::Session { task_id: Some(id), .. } if id == task.id)
                    })
                    .expect("a session tab")
                    .id;
                (task.id, tab)
            })
        });
        settle(cx);
        let mut run = crate::shell::tests::run_fixture(
            21,
            backend_protocol::RunStatus::Running,
            1_700_000_000,
        );
        run.task_id = task_id;
        let run_id = run.id;
        let timeout_at = cx.update(|_, cx| shell.read(cx).utc_now()) + chrono::Duration::hours(1);
        cx.update(|_, cx| {
            let api = shell.read(cx).api.clone();
            api.publish_task_runs(task_id, vec![run]);
            api.publish_run_approvals(
                task_id,
                run_id,
                vec![backend_protocol::ApprovalRecord {
                    id: "approval-wrap".into(),
                    task_run_id: run_id,
                    tool_name: "AskUserQuestion".into(),
                    tool_input: serde_json::json!({"questions": [{
                        "question": "公開レジストリへの登録をどこまで進めますか？ 既存の導線と統計ページの扱いもあわせて決めてください。",
                        "header": "Registry",
                        "multiSelect": false,
                        "options": [
                            {"label": LONG_LABEL, "description": LONG_DESCRIPTION},
                            {"label": URL_LABEL, "description": LONG_DESCRIPTION},
                        ],
                    }]}),
                    created_at: timeout_at - chrono::Duration::hours(2),
                    timeout_at,
                    status: backend_protocol::ApprovalStatus::Pending,
                }],
            );
        });
        settle(cx);
        assert_eq!(
            cx.update(|_, cx| shell.read(cx).composer_question_id(tab, cx)),
            Some("approval-wrap".to_owned()),
            "the question takes the composer's place"
        );

        let card = bounds(cx, "approval-question-card".into());
        assert_option_wraps_inside(cx, 0, card, true);
        assert_option_wraps_inside(cx, 1, card, false);

        // The hover fill and the selection are drawn from the rows' measured
        // geometry; a row inside the card keeps them inside it too.
        let rows = cx.update(|_, cx| {
            shell
                .read(cx)
                .session_ui
                .approval_row_geometries
                .iter()
                .filter(|((id, _, _), _)| id == "approval-wrap")
                .map(|(_, row)| *row)
                .collect::<Vec<_>>()
        });
        assert!(rows.len() >= 2, "every option row is measured: {rows:?}");
        for row in rows {
            assert!(
                px(row.left) >= card.left() && px(row.left + row.width) <= card.right(),
                "row {row:?} stays inside the card {card:?}"
            );
        }
    }

    struct EdgeOptionFixture {
        scroll: ScrollHandle,
    }

    impl Render for EdgeOptionFixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let options = [(LONG_LABEL, true), (URL_LABEL, false)];
            let content =
                div()
                    .px(px(16.0))
                    .flex()
                    .flex_col()
                    .children(options.into_iter().enumerate().map(
                        |(index, (label, recommended))| {
                            let (label, marked) = backend_protocol::split_recommended(label);
                            assert_eq!(marked, recommended);
                            div()
                                .px(px(10.0))
                                .py(px(7.0))
                                .child(question_option_content(
                                    index,
                                    false,
                                    QuestionOptionText {
                                        label: label.to_owned(),
                                        recommended: marked.then(|| "推奨".into()),
                                        description: LONG_DESCRIPTION.to_owned(),
                                    },
                                    div().size(px(13.0)).into_any_element(),
                                ))
                        },
                    ));
            div().w(px(320.0)).child(
                div()
                    .debug_selector(|| "approval-question-card".into())
                    .child(edge_question_viewport(
                        "edge-question-wrap".into(),
                        content.into_any_element(),
                        900.0,
                        self.scroll.clone(),
                    )),
            )
        }
    }

    #[gpui::test]
    fn long_options_wrap_inside_the_edge_question(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let _edge = crate::shell::test_host::open_edge_window(clock, cx);
        let window = cx.update(|cx| {
            cx.open_window(gpui::WindowOptions::default(), |_, cx| {
                cx.new(|_| EdgeOptionFixture {
                    scroll: ScrollHandle::new(),
                })
            })
            .unwrap()
        });
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        let card = bounds(&mut cx, "approval-question-card".into());
        assert_eq!(card.size.width, px(320.0));
        assert_option_wraps_inside(&mut cx, 0, card, true);
        assert_option_wraps_inside(&mut cx, 1, card, false);
    }
}

/// The approval and question cards as a session shows them: one header,
/// a payload that scrolls and expands, one footer grammar, and answers
/// that reach the server as the card says.
#[cfg(test)]
mod card_view_tests {
    use super::*;
    use crate::shell::test_host::{open_fixture_project, open_window_holding_requests, TestHost};
    use std::rc::Rc;

    struct Session {
        shell: Entity<ChroShell>,
        host: Rc<TestHost>,
        cx: gpui::VisualTestContext,
        clock: Rc<crate::shell::host::ManualClock>,
        tab: TabId,
    }

    impl Session {
        /// A running session in a 900×820 window whose run holds `tool`'s
        /// approval with `input`.
        fn holding(tool: &str, input: serde_json::Value, cx: &mut gpui::TestAppContext) -> Self {
            let clock = Rc::new(crate::shell::host::ManualClock::new());
            let (shell, mut window_cx, host) =
                open_window_holding_requests(clock.clone(), "/rpc/approvals/card", cx);
            window_cx.simulate_resize(gpui::size(px(900.0), px(820.0)));
            let project = open_fixture_project(&shell, &mut window_cx);
            let mut session = Self {
                shell,
                host,
                cx: window_cx,
                clock,
                tab: TabId(Uuid::nil()),
            };
            let shell = session.shell.clone();
            let (task_id, tab) = session.cx.update(|_, cx| {
                shell.update(cx, |shell, cx| {
                    let now = shell.utc_now();
                    let mut task = crate::shell::session::optimistic_new_task_row(
                        TabId(Uuid::new_v4()),
                        project,
                        "Release".into(),
                        now,
                    );
                    task.status = backend_protocol::TaskStatus::InProgress;
                    shell.api.publish_tasks(vec![task.clone()]);
                    let feed = shell.feed.take().unwrap();
                    shell.apply_ui_feed(feed, cx);
                    shell.open_session(task.id, task.title.clone(), cx);
                    let tab = shell
                        .workspace
                        .layout
                        .tabs()
                        .into_iter()
                        .find(|tab| {
                            matches!(tab.kind, TabKind::Session { task_id: Some(id), .. } if id == task.id)
                        })
                        .expect("a session tab")
                        .id;
                    (task.id, tab)
                })
            });
            session.tab = tab;
            session.settle();
            let mut run = crate::shell::tests::run_fixture(
                31,
                backend_protocol::RunStatus::Running,
                1_700_000_000,
            );
            run.task_id = task_id;
            let run_id = run.id;
            let timeout_at =
                session.cx.update(|_, cx| shell.read(cx).utc_now()) + chrono::Duration::hours(1);
            session.cx.update(|_, cx| {
                let api = shell.read(cx).api.clone();
                api.publish_task_runs(task_id, vec![run]);
                api.publish_run_approvals(
                    task_id,
                    run_id,
                    vec![backend_protocol::ApprovalRecord {
                        id: "card".into(),
                        task_run_id: run_id,
                        tool_name: tool.into(),
                        tool_input: input,
                        created_at: timeout_at - chrono::Duration::hours(2),
                        timeout_at,
                        status: backend_protocol::ApprovalStatus::Pending,
                    }],
                );
            });
            session.settle();
            session
        }

        fn settle(&mut self) {
            for _ in 0..10 {
                let tick = Duration::from_millis(50);
                self.clock.advance(tick);
                self.cx.executor().advance_clock(tick);
                let shell = self.shell.clone();
                self.cx.update(|_, cx| {
                    shell.update(cx, |shell, cx| {
                        if let Some(feed) = shell.feed.take() {
                            shell.apply_ui_feed(feed, cx);
                        }
                    })
                });
                self.cx.run_until_parked();
            }
        }

        fn bounds(&mut self, selector: &str) -> Option<Bounds<Pixels>> {
            let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
            self.cx.debug_bounds(selector)
        }

        fn drawn(&mut self, selector: &str) -> Bounds<Pixels> {
            self.bounds(selector)
                .unwrap_or_else(|| panic!("{selector} is drawn"))
        }

        fn click(&mut self, selector: &str) {
            let target = self.drawn(selector);
            self.cx
                .simulate_click(target.center(), gpui::Modifiers::none());
            self.settle();
        }

        fn focus(&mut self, control: &str) {
            let shell = self.shell.clone();
            let key = format!("approval:card:{control}");
            self.cx.update(|window, cx| {
                shell.update(cx, |shell, cx| {
                    shell.header_focus_handle(key, cx).focus(window, cx)
                })
            });
            self.settle();
        }

        /// What the card sent the server, once.
        fn responses(&mut self) -> Vec<backend_protocol::ApprovalResponse> {
            let shell = self.shell.clone();
            self.cx.update(|_, cx| {
                shell
                    .read(cx)
                    .api
                    .drain_approval_responses()
                    .into_iter()
                    .map(|pending| pending.response)
                    .collect()
            })
        }
    }

    fn decision(response: &backend_protocol::ApprovalResponse) -> Option<&str> {
        response
            .answers
            .as_ref()
            .and_then(|answers| answers.get("decision"))
            .map(String::as_str)
    }

    fn inside(outer: Bounds<Pixels>, inner: Bounds<Pixels>) -> bool {
        inner.left() >= outer.left()
            && inner.right() <= outer.right()
            && inner.top() >= outer.top()
            && inner.bottom() <= outer.bottom()
    }

    fn release_command() -> String {
        let mut lines = vec![
            "./scripts/build-release.sh --target aarch64-apple-darwin --profile release --sign \"Developer ID Application\" --notarize --staple --output dist/app-1.43.0-beta.tar.gz".to_owned(),
        ];
        lines.extend((2..=28).map(|n| format!("echo step {n}")));
        lines.push("rsync -av --delete dist/ deploy@release-host:/srv/app/beta/".to_owned());
        lines.push("ssh deploy@release-host 'cd /srv/app && rm -rf beta/previous'".to_owned());
        lines.extend((31..=40).map(|n| format!("echo step {n}")));
        lines.join("\n")
    }

    #[gpui::test]
    fn policy_detail_is_loaded_once_and_appears_above_the_payload(cx: &mut gpui::TestAppContext) {
        let mut session = Session::holding(
            "Bash",
            serde_json::json!({"command": "bun run db:migrate --env prod"}),
            cx,
        );
        assert!(session.bounds("approval-policy").is_none());
        assert_eq!(session.host.held_requests(), ["/rpc/approvals/card"]);
        session.host.answer_held_request(
            200,
            serde_json::json!({
                "status": {"status": "pending"},
                "request": {
                    "id": "card", "task_run_id": "00000000-0000-0000-0000-000000000001",
                    "tool_name": "Bash", "tool_input": {},
                    "created_at": "2026-12-29T00:00:00Z", "timeout_at": "2026-12-29T01:00:00Z",
                    "rule_matches": [{
                        "plugin_id": "migration-guard", "version": "1.2.0", "sha256": "a".repeat(64),
                        "rule_id": "prod-apply", "title": "Migration guard", "reason": "Production",
                        "target": "bun run db:migrate --env prod", "decision": "require_approval"
                    }]
                }
            }),
        );
        session.settle();
        let policy = session.drawn("approval-policy");
        assert!(session.drawn("approval-card-header").bottom() <= policy.top());
        assert!(policy.bottom() <= session.drawn("approval-payload-scroll").top());
        session.focus("allow");
        assert!(session.host.held_requests().is_empty());
        assert!(session.bounds("approval-policy").is_some());
    }

    #[gpui::test]
    fn a_command_card_flags_risky_lines_scrolls_both_ways_and_expands(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut session = Session::holding(
            "Bash",
            serde_json::json!({
                "command": release_command(),
                "description": "Builds, signs, uploads and removes the previous release.",
                "cwd": "~/workspace/app",
            }),
            cx,
        );
        let card = session.drawn("approval-decision-card");
        let header = session.drawn("approval-card-header");
        let badge = session.drawn("approval-risk-badge");
        assert!(inside(header, badge), "the risk badge sits in the header");
        assert!(session.bounds("approval-attention-0").is_some());
        assert!(session.bounds("approval-attention-1").is_some());

        // Collapsed, the box keeps its height and every line its one-line
        // width: line 40 lies below the box, line 1 runs past its right edge.
        let scroll = session.drawn("approval-payload-scroll");
        assert_eq!(
            scroll.size.height,
            px(crate::approval_ui::PAYLOAD_COLLAPSED_HEIGHT)
        );
        assert!(
            inside(card, scroll),
            "the box {scroll:?} stays in the card {card:?}"
        );
        let first = session.drawn("approval-payload-line-0");
        assert_eq!(
            first.size.height,
            px(PAYLOAD_LINE_HEIGHT),
            "line 1 stays on one line"
        );
        assert!(
            first.right() > scroll.right(),
            "line 1 {first:?} scrolls sideways"
        );
        // Every row spans the longest, so a short risky row's tint runs on
        // under the long line when the box is scrolled sideways.
        let rm = session.drawn("approval-payload-line-29");
        assert_eq!(rm.size.width, first.size.width, "row widths match");
        let last = session.drawn("approval-payload-line-39");
        assert!(
            last.top() >= scroll.bottom(),
            "line 40 {last:?} is scrolled to"
        );

        // The chip for `rm -rf` (line 30) brings its line into the box.
        let rm = session.drawn("approval-payload-line-29");
        assert!(rm.top() >= scroll.bottom(), "line 30 starts below the box");
        session.click("approval-attention-1");
        let rm = session.drawn("approval-payload-line-29");
        let scroll = session.drawn("approval-payload-scroll");
        assert!(
            rm.top() >= scroll.top() && rm.bottom() <= scroll.bottom(),
            "line 30 {rm:?} is in view in {scroll:?}"
        );

        // Expanded, long lines wrap and the box grows with the window.
        session.click("approval-payload-toggle");
        let scroll = session.drawn("approval-payload-scroll");
        assert!(
            scroll.size.height > px(crate::approval_ui::PAYLOAD_COLLAPSED_HEIGHT),
            "the expanded box {scroll:?} is taller"
        );
        let first = session.drawn("approval-payload-line-0");
        let text = session.drawn("approval-payload-text-0");
        assert!(
            first.size.height > px(PAYLOAD_LINE_HEIGHT),
            "line 1 wraps: {first:?}"
        );
        assert_eq!(first.size.height, text.size.height, "its row grows with it");
        assert!(first.right() <= scroll.right(), "line 1 fits the box");
        session.click("approval-payload-toggle");
        let scroll = session.drawn("approval-payload-scroll");
        assert_eq!(
            scroll.size.height,
            px(crate::approval_ui::PAYLOAD_COLLAPSED_HEIGHT)
        );

        // One footer: the Esc hint on the left, deny then allow on the
        // right, and no session grant a command cannot have.
        let hint = session.drawn("approval-esc-hint");
        let deny = session.drawn("approval-action-deny");
        let allow = session.drawn("approval-action-allow");
        assert!(hint.right() < deny.left() && deny.right() < allow.left());
        assert!(
            card.right() - allow.right() <= px(18.0),
            "allow ends the footer"
        );
        assert!(session.bounds("approval-action-allow-session").is_none());

        session.click("approval-action-allow");
        let responses = session.responses();
        assert_eq!(responses.len(), 1);
        assert_eq!(
            responses[0].status,
            backend_protocol::ApprovalStatus::Approved
        );
        assert_eq!(decision(&responses[0]), Some("allow"));
    }

    #[gpui::test]
    fn escape_denies_and_command_return_allows_a_focused_card(cx: &mut gpui::TestAppContext) {
        let mut session = Session::holding("Bash", serde_json::json!({"command": "ls -la"}), cx);
        assert!(
            session.bounds("approval-risk-badge").is_none(),
            "ls is not risky"
        );
        assert!(session.bounds("approval-attention").is_none());
        session.focus("deny");
        session.cx.simulate_keystrokes("escape");
        session.settle();
        let responses = session.responses();
        assert_eq!(responses.len(), 1);
        assert_eq!(decision(&responses[0]), Some("deny"));

        let mut session = Session::holding("Bash", serde_json::json!({"command": "ls -la"}), cx);
        session.focus("deny");
        session.cx.simulate_keystrokes("cmd-enter");
        session.settle();
        let responses = session.responses();
        assert_eq!(responses.len(), 1);
        assert_eq!(decision(&responses[0]), Some("allow"));
    }

    #[gpui::test]
    fn an_mcp_card_lists_its_arguments_and_grants_the_session(cx: &mut gpui::TestAppContext) {
        let query = "UPDATE subscriptions\n   SET status = 'canceled', canceled_at = now()\n WHERE plan_id IN (SELECT id FROM plans WHERE legacy = true AND region IN ('us-east-1', 'eu-west-1', 'ap-northeast-1'))\nRETURNING id, customer_id;";
        let mut session = Session::holding(
            crate::approval_ui::MCP_APPROVAL_TOOL_NAME,
            serde_json::json!({
                "server": "postgres",
                "title": "execute_sql",
                "message": "Update subscriptions in the production database?",
                "risk_level": "low",
                "params": [
                    {"label": "database", "value": "production"},
                    {"label": "query", "value": query},
                    {"label": "dry_run", "value": "false"},
                ],
                "options": ["allow", "allow_session", "deny"],
            }),
            cx,
        );
        assert!(session.bounds("approval-risk-badge").is_some());
        assert!(session.bounds("approval-attention-1").is_some());
        let scroll = session.drawn("approval-payload-scroll");
        let query_row = session.drawn("approval-payload-argument-1");
        assert!(
            query_row.right() > scroll.right(),
            "the long query scrolls sideways"
        );
        assert_eq!(query_row.size.height, px(4.0 * PAYLOAD_LINE_HEIGHT + 6.0));

        let deny = session.drawn("approval-action-deny");
        let session_grant = session.drawn("approval-action-allow-session");
        let allow = session.drawn("approval-action-allow");
        assert!(deny.right() < session_grant.left() && session_grant.right() < allow.left());
        session.click("approval-action-allow-session");
        let responses = session.responses();
        assert_eq!(responses.len(), 1);
        assert_eq!(decision(&responses[0]), Some("allow_session"));
    }

    fn registry_question(multi_select: bool) -> serde_json::Value {
        serde_json::json!({"questions": [{
            "question": "How far should the registry listing go?",
            "header": "Registry",
            "multiSelect": multi_select,
            "options": [
                {"label": "List everywhere (Recommended)", "description": "Five registries and a stats page"},
                {"label": "Only the official registry", "description": "Wait for a response first"},
                {"label": "Skip it", "description": "Not this time"},
            ],
        }]})
    }

    #[gpui::test]
    fn collapsed_question_hides_answers_and_ignores_number_keys(cx: &mut gpui::TestAppContext) {
        let mut session = Session::holding("AskUserQuestion", registry_question(false), cx);
        session.click("approval-question-collapse");
        assert!(session.bounds("approval-option-label-1").is_none());
        assert!(session.bounds("approval-question-footer").is_none());
        assert!(session.drawn("approval-question-card").size.height <= px(44.0));
        session.focus("collapse");
        session.cx.simulate_keystrokes("2");
        session.settle();
        assert!(session.responses().is_empty());

        session.click("approval-question-collapse");
        session.drawn("approval-option-label-1");
        session.drawn("approval-question-footer");
        session.focus("collapse");
        session.cx.simulate_keystrokes("2");
        session.settle();
        let responses = session.responses();
        assert_eq!(responses.len(), 1);
        assert_eq!(
            responses[0].answers.as_ref().unwrap()["How far should the registry listing go?"],
            "Only the official registry"
        );
    }

    #[gpui::test]
    fn a_single_choice_answers_on_click_and_its_footer_has_no_stop(cx: &mut gpui::TestAppContext) {
        let mut session = Session::holding("AskUserQuestion", registry_question(false), cx);
        assert!(session.host.held_requests().is_empty());
        let tab = session.tab;
        let shell = session.shell.clone();
        assert!(
            session
                .cx
                .update(|_, cx| shell.read(cx).tab_is_sending(tab, cx)),
            "the run is live, where a stop button used to sit"
        );
        assert!(session.bounds("approval-choice-badge").is_some());
        assert!(session.bounds("approval-question-hint").is_some());
        assert!(session.bounds("approval-option-checkbox-false").is_none());
        assert!(session.bounds("approval-question-send").is_none());
        let footer = session.drawn("approval-question-footer");
        let skip = session.drawn("approval-question-skip");
        assert!(
            footer.right() - skip.right() <= px(17.0),
            "Skip {skip:?} ends the footer {footer:?}"
        );
        session.click("approval-option-label-1");
        let responses = session.responses();
        assert_eq!(responses.len(), 1);
        assert_eq!(
            responses[0].answers.as_ref().unwrap()["How far should the registry listing go?"],
            "Only the official registry"
        );
    }

    #[gpui::test]
    fn multiple_choice_checks_boxes_and_sends_on_the_send_button(cx: &mut gpui::TestAppContext) {
        let mut session = Session::holding("AskUserQuestion", registry_question(true), cx);
        assert!(session.bounds("approval-option-checkbox-false").is_some());
        assert!(session.bounds("approval-option-checkbox-true").is_none());
        let footer = session.drawn("approval-question-footer");
        let skip = session.drawn("approval-question-skip");
        let send = session.drawn("approval-question-send");
        assert!(skip.right() < send.left());
        assert!(footer.right() - send.right() <= px(17.0));
        // Nothing checked: the button is there and sends nothing.
        session.click("approval-question-send");
        assert!(session.responses().is_empty());
        session.click("approval-option-label-0");
        session.click("approval-option-label-2");
        assert!(session.bounds("approval-option-checkbox-true").is_some());
        assert!(
            session.responses().is_empty(),
            "checking a box does not answer"
        );
        session.click("approval-question-send");
        let responses = session.responses();
        assert_eq!(responses.len(), 1);
        assert_eq!(
            responses[0].answers.as_ref().unwrap()["How far should the registry listing go?"],
            "List everywhere (Recommended), Skip it"
        );
    }

    fn release_reply() -> serde_json::Value {
        let contents = [
            "**v1.43 release decision: the beta rollout is a Go**",
            "",
            "- macOS and Windows builds are notarized",
            "- E2E passed 128 of 128, no crash reports",
            "",
            "Run `release rollback 1.42.3` if a rollback is needed. @release-oncall",
        ]
        .join("\n");
        serde_json::json!({
            "origin": {
                "trigger": {"kind": "slack_mention", "workspace": "T", "channel": "C",
                            "mention": "@chro", "continue_thread": true},
                "author": "alice", "channel": "release-eng",
                "thread_url": "https://slack.com/archives/C/p1",
                "max_minutes": 30, "max_turns": 40,
                "require_approval_for_external_writes": true, "status": "admitted"
            },
            "proposal": {
                "action": "Reply in thread",
                "destination": "Slack #release-eng",
                "contents": contents,
            }
        })
    }

    #[gpui::test]
    fn an_external_write_previews_the_full_post_and_takes_changes_inline(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut session = Session::holding(
            crate::approval_ui::EXTERNAL_WRITE_TOOL_NAME,
            release_reply(),
            cx,
        );
        let card = session.drawn("approval-decision-card");
        let destination = session.drawn("external-write-destination");
        let preview = session.drawn("external-write-preview");
        assert!(
            destination.bottom() <= preview.top(),
            "where it goes, then what"
        );
        assert!(inside(card, preview));
        assert!(session.bounds("external-write-rendered").is_some());
        assert!(session.bounds("external-write-characters").is_some());
        session.click("external-write-view-markdown");
        assert!(session.bounds("external-write-markdown").is_some());
        assert!(session.bounds("external-write-rendered").is_none());
        session.click("external-write-view-preview");
        assert!(session.bounds("external-write-rendered").is_some());

        // Asking for changes opens a field in the card and holds the approve.
        session.click("approval-action-revise");
        let revision = session.drawn("external-write-revision");
        assert!(inside(card, revision));
        assert!(session.bounds("approval-action-allow").is_none());
        let shell = session.shell.clone();
        let focused = session.cx.update(|window, cx| {
            shell.read(cx).session_ui.approval_other_inputs["card"]
                .read(cx)
                .focus_handle()
                .is_focused(window)
        });
        assert!(focused, "the field has the keyboard");
        session.cx.simulate_input("Drop the test counts");
        session.cx.simulate_keystrokes("ctrl-enter");
        session.settle();
        let responses = session.responses();
        assert_eq!(responses.len(), 1);
        assert_eq!(
            responses[0].status,
            backend_protocol::ApprovalStatus::Denied {
                reason: Some(crate::approval_ui::EXTERNAL_WRITE_REVISE_MESSAGE.into())
            }
        );
    }

    #[gpui::test]
    fn cancelling_changes_brings_the_approve_back(cx: &mut gpui::TestAppContext) {
        let mut session = Session::holding(
            crate::approval_ui::EXTERNAL_WRITE_TOOL_NAME,
            release_reply(),
            cx,
        );
        session.click("approval-action-revise");
        assert!(session.bounds("external-write-revision").is_some());
        session.click("approval-revise-cancel");
        assert!(session.bounds("external-write-revision").is_none());
        assert!(session.bounds("approval-action-allow").is_some());
        assert!(session.responses().is_empty());
    }
}
