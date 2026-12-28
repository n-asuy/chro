//! Approval cards above the composer.
use super::*;
use crate::approval_ui::time_left_text;
use backend_protocol::TimeLeft;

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
    Composer {
        tab_id: TabId,
        card: bool,
        body_max_height: f32,
    },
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
            tab_id,
            card,
            body_max_height: question_body_max_height(viewport_height),
        };
        self.approval_card(prompt, placement, cx)
            .map(|card| crate::shell::regions::probe_region("approval-card", card))
    }

    pub(in crate::shell) fn question_action_label(&self, action: QuestionAction) -> &'static str {
        match action {
            QuestionAction::Skip => self.locale().text(M::OnboardingSkip),
            QuestionAction::Next => self.text(T::RecoveryContinue),
            QuestionAction::Submit => self.text(T::QuestionFinish),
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
            ApprovalPrompt::Questions { questions, .. } => {
                let flow = self.session_ui.approval_flows.get(&approval_id)?;
                let index = flow.index.min(questions.len().saturating_sub(1));
                let question = questions.get(index)?;
                let answer = flow.answers.get(&index).cloned().unwrap_or_default();
                let action = flow.action(questions.len());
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
                                let arrow_shown =
                                    active && !question.multi_select && !submitting;
                                let arrow = icon("arrow-up", 13.0, p::muted())
                                    .tween_with(
                                        "submit-arrow-scale",
                                        if arrow_shown { 1.0 } else { 0.6 },
                                        crate::motion::Motion::new(
                                            80,
                                            framer_spring_no_bounce_progress,
                                        ),
                                        |glyph, scale| {
                                            glyph.with_transformation(Transformation::scale(
                                                gpui::size(scale, scale),
                                            ))
                                        },
                                    );
                                question_option_content(
                                    option_index,
                                    selected,
                                    QuestionOptionText {
                                        label: label.to_owned(),
                                        recommended: recommended
                                            .then(|| self.text(T::QuestionRecommended).into()),
                                        description: option.description.clone(),
                                    },
                                    div()
                                        .child(arrow)
                                        .tween_with(
                                            "submit-arrow-opacity",
                                            if arrow_shown { 1.0 } else { 0.0 },
                                            crate::motion::Motion::new(
                                                if active { 80 } else { 60 },
                                                framer_ease_out,
                                            ),
                                            |chip, opacity| chip.opacity(opacity),
                                        )
                                        .into_any_element(),
                                )
                            })
                            .into_any_element(),
                    );
                }

                let mut controls =
                    Some(self.question_action_bar(&approval_id, action, submitting, placement, cx));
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
                            .when(!edge_card, |row| row.children(controls.take()))
                            .into_any_element(),
                    );
                }
                let mut footer = None;
                if let Some(controls) = controls {
                    let bar = div()
                        .flex()
                        .justify_end()
                        .px(px(10.0))
                        .py(px(8.0))
                        .child(controls);
                    if edge_card {
                        footer = Some(bar.border_t_1().border_color(p::card_border()));
                    } else {
                        rows.push(bar.into_any_element());
                    }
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
                    .pb(px(4.0))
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
                let header = self.question_header(
                    &approval_id,
                    &question.header,
                    time_left,
                    index,
                    questions.len(),
                    action,
                    submitting,
                    cx,
                );
                let body = if let Some(footer) = footer {
                    div()
                        .w_full()
                        .min_w_0()
                        .child(EdgeQuestionBody {
                            id: format!("edge-question-{approval_id}-{index}").into(),
                            content: question_region,
                        })
                        .child(footer)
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
                div()
                    .w_full()
                    .min_w_0()
                    .debug_selector(|| "approval-question-card".into())
                    .child(header)
                    .child(body)
                    .into_any_element()
            }
            ApprovalPrompt::Mcp { prompt, .. } => {
                let mut params = Vec::new();
                for (param_index, param) in prompt.params.into_iter().enumerate() {
                    let block = param.value.contains('\n');
                    params.push(
                        div()
                            .border_t_1()
                            .border_color(p::card_border())
                            .px(px(10.0))
                            .py(px(7.0))
                            .flex()
                            .gap(px(if block { 2.0 } else { 10.0 }))
                            .when(block, |row| row.flex_col())
                            .child(
                                div()
                                    .when(!block, |label| label.w(px(96.0)).flex_none())
                                    .text_size(px(11.0))
                                    .text_color(p::muted())
                                    .child(param.label),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "mcp-param-{approval_id}-{param_index}"
                                    )))
                                    .min_w_0()
                                    .flex_1()
                                    .text_size(px(11.0))
                                    .when(block, |value| {
                                        value
                                            .max_h(px(160.0))
                                            .overflow_scroll()
                                            .whitespace_nowrap()
                                            .font_family(p::MONO_FONT)
                                    })
                                    .child(param.value),
                            )
                            .into_any_element(),
                    );
                }
                let mut options = Vec::new();
                for (index, decision) in prompt.options.into_iter().enumerate() {
                    let click_shell = shell.clone();
                    let click_id = approval_id.clone();
                    options.push(
                        div()
                            .id(SharedString::from(format!(
                                "mcp-approval-{approval_id}-{index}"
                            )))
                            .track_focus(&self.header_focus_handle(
                                format!("approval:{approval_id}:row:{index}"),
                                cx,
                            ))
                            .focus_visible(|style| p::focus_ring_style(style).bg(p::hover()))
                            .relative()
                            .child(self.approval_control_measurement(
                                format!("approval:{approval_id}:row:{index}"),
                                cx,
                            ))
                            .min_h(px(42.0))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .px(px(10.0))
                            .rounded(px(6.0))
                            .when(!submitting, |row| {
                                row.cursor_pointer().hover(|style| style.bg(p::hover()))
                            })
                            .when(submitting, |row| row.opacity(0.6).cursor_not_allowed())
                            .on_click(move |_event, _window, cx| {
                                if !submitting {
                                    let _ = click_shell.update(cx, |shell, cx| {
                                        shell.decide_mcp_approval(&click_id, decision, cx)
                                    });
                                }
                            })
                            .child(
                                div()
                                    .size(px(20.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(5.0))
                                    .border_1()
                                    .border_color(p::card_border())
                                    .text_size(px(10.0))
                                    .text_color(p::muted())
                                    .child((index + 1).to_string()),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(if decision == McpDecision::Deny {
                                        p::muted()
                                    } else {
                                        p::text()
                                    })
                                    .child(div().child(decision.label(locale)))
                                    .when_some(decision.hint(locale), |column, hint| {
                                        column.child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(p::muted())
                                                .child(hint),
                                        )
                                    }),
                            )
                            .into_any_element(),
                    );
                }
                let title = prompt
                    .title
                    .map(|title| format!("{title} · {}", prompt.server))
                    .unwrap_or(prompt.server);
                div()
                    .child(
                        div()
                            .px(px(16.0))
                            .pt(px(14.0))
                            .pb(px(7.0))
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .text_size(px(11.5))
                            .text_color(p::muted())
                            .child(title)
                            .when(
                                prompt
                                    .risk_level
                                    .as_deref()
                                    .is_some_and(|risk| risk != "low"),
                                |header| {
                                    header.child(
                                        div()
                                            .px(px(5.0))
                                            .py(px(1.0))
                                            .rounded(px(3.0))
                                            .border_1()
                                            .border_color(p::deleted())
                                            .text_size(px(9.5))
                                            .text_color(p::deleted())
                                            .child(
                                                locale.original_text(T::McpApprovalElevatedRisk),
                                            ),
                                    )
                                },
                            )
                            .child(div().flex_1())
                            .child(time_left),
                    )
                    .child(
                        div()
                            .px(px(16.0))
                            .pb(px(10.0))
                            .text_size(px(15.0))
                            .child(prompt.message),
                    )
                    .when(!params.is_empty(), |card| {
                        card.child(
                            div()
                                .id(SharedString::from(format!(
                                    "mcp-arguments-scroll-{approval_id}"
                                )))
                                .overflow_hidden()
                                .mx(px(12.0))
                                .mb(px(8.0))
                                .rounded(px(7.0))
                                .border_1()
                                .border_color(p::card_border())
                                .bg(p::hover())
                                .children(params),
                        )
                    })
                    .child(
                        div()
                            .px(px(7.0))
                            .pb(px(8.0))
                            .flex()
                            .flex_col()
                            .children(options),
                    )
                    .into_any_element()
            }
            ApprovalPrompt::Guarded {
                request: GuardedRequest::ExternalWrite(write),
                ..
            } => self.external_write_card(&approval_id, &write, time_left, submitting, cx),
            ApprovalPrompt::Guarded { request, .. } => {
                let approve_shell = shell.clone();
                let approve_id = approval_id.clone();
                let deny_shell = shell;
                let deny_id = approval_id.clone();
                let is_command = matches!(request, GuardedRequest::Command { .. });
                div()
                    .child(
                        div()
                            .px(px(16.0))
                            .pt(px(14.0))
                            .pb(px(6.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .text_size(px(11.5))
                            .text_color(p::muted())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(locale.text(M::ApprovalRequired)),
                            )
                            .child(time_left),
                    )
                    .child(
                        div()
                            .px(px(16.0))
                            .pb(px(9.0))
                            .text_size(px(15.0))
                            .child(request.title(locale)),
                    )
                    .when_some(request.reason().map(str::to_owned), |card, reason| {
                        card.child(
                            div()
                                .px(px(16.0))
                                .pb(px(9.0))
                                .text_size(px(12.0))
                                .text_color(p::muted())
                                .child(reason),
                        )
                    })
                    .child(
                        div()
                            .mx(px(12.0))
                            .max_h(px(150.0))
                            .overflow_hidden()
                            .rounded(px(7.0))
                            .border_1()
                            .border_color(p::card_border())
                            .bg(p::hover())
                            .p(px(9.0))
                            .text_size(px(11.0))
                            .when(is_command, |body| body.font_family(p::MONO_FONT))
                            .child(request.body().to_owned()),
                    )
                    .child(
                        div()
                            .h(px(46.0))
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(7.0))
                            .px(px(12.0))
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "guarded-approval-deny-{approval_id}"
                                    )))
                                    .track_focus(&self.header_focus_handle(
                                        format!("approval:{approval_id}:deny"),
                                        cx,
                                    ))
                                    .focus_visible(|style| {
                                        p::focus_ring_style(style).bg(p::hover())
                                    })
                                    .relative()
                                    .child(self.approval_control_measurement(
                                        format!("approval:{approval_id}:deny"),
                                        cx,
                                    ))
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(5.0))
                                    .text_size(px(11.5))
                                    .text_color(p::muted())
                                    .cursor_pointer()
                                    .hover(|style| style.bg(p::hover()))
                                    .on_click(move |_event, _window, cx| {
                                        if !submitting {
                                            let _ = deny_shell.update(cx, |shell, cx| {
                                                shell.decide_guarded_approval(&deny_id, false, cx)
                                            });
                                        }
                                    })
                                    .child(self.text(T::McpApprovalDeny)),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "guarded-approval-allow-{approval_id}"
                                    )))
                                    .track_focus(&self.header_focus_handle(
                                        format!("approval:{approval_id}:allow"),
                                        cx,
                                    ))
                                    .focus_visible(|style| {
                                        p::focus_ring_style(style).bg(p::hover())
                                    })
                                    .relative()
                                    .child(self.approval_control_measurement(
                                        format!("approval:{approval_id}:allow"),
                                        cx,
                                    ))
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(5.0))
                                    .bg(p::blue())
                                    .text_size(px(11.5))
                                    .text_color(p::primary_foreground())
                                    .cursor_pointer()
                                    .hover(|style| style.opacity(0.9))
                                    .on_click(move |_event, _window, cx| {
                                        if !submitting {
                                            let _ = approve_shell.update(cx, |shell, cx| {
                                                shell.decide_guarded_approval(&approve_id, true, cx)
                                            });
                                        }
                                    })
                                    .child(self.text(T::McpApprovalAllow)),
                            ),
                    )
                    .into_any_element()
            }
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

    /// An automation's write outside chro, held for the owner: whose it is,
    /// the question, why it waits, what it would do, and the three answers.
    fn external_write_card(
        &self,
        approval_id: &str,
        write: &crate::approval_ui::ExternalWrite,
        time_left: TimeLeftLabel,
        submitting: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::approval_ui::ExternalWrite;
        let locale = self.locale();
        let automation = write
            .automation_id
            .and_then(|id| self.automations.store.automation(id))
            .map(|automation| automation.name.as_str());
        let [decline, revise, approve] = ExternalWrite::decision_labels(locale);
        let rows = write
            .rows(locale)
            .into_iter()
            .enumerate()
            .map(|(index, (label, value))| {
                div()
                    .when(index > 0, |row| {
                        row.border_t_1().border_color(p::card_border())
                    })
                    .flex()
                    .items_start()
                    .gap(px(12.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .child(
                        div()
                            .w(px(96.0))
                            .flex_none()
                            .text_size(px(11.5))
                            .text_color(p::muted())
                            .child(label),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(p::text())
                            .child(value.to_owned()),
                    )
            });
        let button =
            |control: &'static str, label: &'static str, primary: bool, cx: &mut Context<Self>| {
                let focus = format!("approval:{approval_id}:{control}");
                let click_id = approval_id.to_owned();
                div()
                    .id(SharedString::from(format!(
                        "external-write-{control}-{approval_id}"
                    )))
                    .track_focus(&self.header_focus_handle(focus.clone(), cx))
                    .focus_visible(|style| p::focus_ring_style(style).bg(p::hover()))
                    .relative()
                    .child(self.approval_control_measurement(focus, cx))
                    .h(px(28.0))
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .px(px(11.0))
                    .rounded(px(6.0))
                    .text_size(px(12.0))
                    .when(primary, |button| {
                        button
                            .bg(p::blue())
                            .text_color(p::primary_foreground())
                            .hover(|style| style.opacity(0.9))
                    })
                    .when(!primary, |button| {
                        button
                            .text_color(p::icon_fg())
                            .hover(|style| style.bg(p::hover()).text_color(p::text()))
                    })
                    .when(!submitting, |button| button.cursor_pointer())
                    .on_click(cx.surface_listener(move |shell, _event, window, cx| {
                        if submitting {
                            return;
                        }
                        match control {
                            "allow" => shell.decide_guarded_approval(&click_id, true, cx),
                            "revise" => shell.revise_external_write(&click_id, window, cx),
                            _ => shell.decide_guarded_approval(&click_id, false, cx),
                        }
                    }))
                    .child(label)
                    .when(primary, |button| {
                        button.child(
                            div()
                                .px(px(4.0))
                                .rounded(px(4.0))
                                .border_1()
                                .border_color(p::primary_foreground().opacity(0.45))
                                .text_size(px(10.5))
                                .child("⌘⏎"),
                        )
                    })
            };
        div()
            .debug_selector(|| "external-write-approval-card".into())
            .child(
                div()
                    .px(px(16.0))
                    .pt(px(14.0))
                    .pb(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .text_size(px(11.5))
                    .text_color(p::muted())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(write.header(locale, automation)),
                    )
                    .child(time_left),
            )
            .child(
                div()
                    .px(px(16.0))
                    .pb(px(6.0))
                    .text_size(px(15.0))
                    .child(write.title(locale)),
            )
            .child(
                div()
                    .px(px(16.0))
                    .pb(px(10.0))
                    .text_size(px(12.0))
                    .text_color(p::muted())
                    .child(ExternalWrite::reason(locale)),
            )
            .child(
                div()
                    .mx(px(12.0))
                    .overflow_hidden()
                    .rounded(px(7.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::hover())
                    .children(rows),
            )
            .child(
                div()
                    .h(px(50.0))
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(6.0))
                    .px(px(12.0))
                    .child(button("deny", decline, false, cx))
                    .child(button("revise", revise, false, cx))
                    .child(button("allow", approve, true, cx)),
            )
            .into_any_element()
    }

    /// The question's own header on the left; the time left, and with
    /// several questions a back arrow, the position, and a forward arrow on
    /// the right.
    #[allow(clippy::too_many_arguments)]
    fn question_header(
        &self,
        approval_id: &str,
        header: &str,
        time_left: TimeLeftLabel,
        index: usize,
        count: usize,
        action: QuestionAction,
        submitting: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shell = cx.weak_entity();
        let mut arrow =
            |control: &'static str, glyph: &'static str, enabled: bool, tooltip: &'static str| {
                let shell = shell.clone();
                let id = approval_id.to_owned();
                let key = format!("approval:{approval_id}:{control}");
                div()
                    .id(SharedString::from(format!(
                        "approval-{control}-{approval_id}"
                    )))
                    .track_focus(&self.header_focus_handle(key.clone(), cx))
                    .relative()
                    .child(self.approval_control_measurement(key, cx))
                    .focus_visible(|style| p::focus_ring_style(style).bg(p::hover()))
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
                                let _ = shell.update(cx, |shell, cx| match control {
                                    "back" => shell.back_question_approval(&id, cx),
                                    _ => shell.run_question_action(&id, cx),
                                });
                            })
                    })
                    .tooltip_text(cx, tooltip.to_owned(), ui_core::MOTION.tooltip_dense_delay)
                    .child(icon(glyph, 12.0, p::muted()))
            };
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .min_h(px(36.0))
            .pl(px(16.0))
            .pr(px(10.0))
            .pt(px(8.0))
            .pb(px(2.0))
            .text_size(px(11.5))
            .text_color(p::muted())
            .child(div().flex_1().min_w_0().truncate().child(header.to_owned()))
            .child(time_left)
            .when(count > 1, |row| {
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
            .into_any_element()
    }

    /// The answer row's single button (Skip until answered, then Continue
    /// or Finish), and in the composer's place the run's Stop button.
    fn question_action_bar(
        &self,
        approval_id: &str,
        action: QuestionAction,
        submitting: bool,
        placement: ApprovalPlacement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shell = cx.weak_entity();
        let action_shell = shell.clone();
        let action_id = approval_id.to_owned();
        let key = format!("approval:{approval_id}:action");
        let primary = action != QuestionAction::Skip;
        let stop_tab = match placement {
            ApprovalPlacement::Composer { tab_id, .. } if self.tab_is_sending(tab_id, cx) => {
                Some(tab_id)
            }
            _ => None,
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .id(SharedString::from(format!("approval-action-{approval_id}")))
                    .track_focus(&self.header_focus_handle(key.clone(), cx))
                    .relative()
                    .child(self.approval_control_measurement(key, cx))
                    .focus_visible(|style| p::focus_ring_style(style).bg(p::hover()))
                    .h(px(26.0))
                    .px(px(11.0))
                    .flex()
                    .items_center()
                    .rounded(px(7.0))
                    .text_size(px(11.5))
                    .when(primary, |button| {
                        button.bg(p::blue()).text_color(p::primary_foreground())
                    })
                    .when(!primary, |button| {
                        button
                            .border_1()
                            .border_color(p::card_border())
                            .text_color(p::text())
                    })
                    .when(submitting, |button| {
                        button.opacity(0.45).cursor_not_allowed()
                    })
                    .when(!submitting, |button| {
                        button.cursor_pointer().hover(move |style| {
                            if primary {
                                style.opacity(0.9)
                            } else {
                                style.bg(p::hover())
                            }
                        })
                    })
                    .on_click(move |_event, _window, cx| {
                        cx.stop_propagation();
                        if !submitting {
                            let _ = action_shell
                                .update(cx, |shell, cx| shell.run_question_action(&action_id, cx));
                        }
                    })
                    .child(self.question_action_label(action)),
            )
            .when_some(stop_tab, |bar, tab_id| {
                let stopping = self.tab_is_stopping(tab_id, cx);
                bar.child(
                    self.laid_out_for(
                        vec![format!("composer.stop:{tab_id}")],
                        crate::input_chrome::composer_action(
                            SharedString::from(format!("approval-stop-{tab_id}")),
                            !stopping,
                        )
                        .bg(p::primary_alpha(0.1))
                        .on_click(move |_event, _window, cx| {
                            cx.stop_propagation();
                            if !stopping {
                                let _ = shell
                                    .update(cx, |shell, cx| shell.cancel_tab_prompt(tab_id, cx));
                            }
                        })
                        .tooltip_text(
                            cx,
                            self.text(T::StopButtonLabel).to_owned(),
                            ui_core::MOTION.tooltip_dense_delay,
                        )
                        .when(!stopping, |button| {
                            button.child(icon("square", 15.0, p::blue()))
                        })
                        .when(stopping, |button| {
                            button.child(crate::icons::spinner(14.0, p::blue()))
                        }),
                    ),
                )
            })
            .into_any_element()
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

/// The square that leads an option row: its 1-based number, or a check once
/// the option is selected.
struct OptionKeycap {
    text: SharedString,
    selected: bool,
}

impl OptionKeycap {
    fn for_option(option_index: usize, selected: bool) -> Self {
        let text = if selected {
            "✓".to_string()
        } else {
            (option_index + 1).to_string()
        };
        Self {
            text: text.into(),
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
        let height = super::super::edge::session_panel_height(window.viewport_size().height.into());
        edge_question_viewport(self.id, self.content, height, scroll)
    }
}

fn edge_question_viewport(
    id: SharedString,
    content: AnyElement,
    panel_height: f32,
    scroll: ScrollHandle,
) -> impl IntoElement {
    // Reserve the session title/status, composer insets, question header
    // and action row. Leave some transcript visible on a full-height card.
    let max_height = (panel_height - 200.0).clamp(40.0, 340.0);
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
        for (panel_height, expected_height) in [(640.0, 340.0), (420.0, 220.0)] {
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
