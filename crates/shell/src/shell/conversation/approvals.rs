//! Approval cards above the composer.
use super::*;

impl ChroShell {
    pub(in crate::shell) fn approval_panel(
        &self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let panels = self
            .approvals_for_tab(tab_id)
            .into_iter()
            .filter_map(|prompt| self.approval_card(prompt, cx))
            .map(|card| crate::shell::regions::probe_region("approval-card", card))
            .collect::<Vec<_>>();
        (!panels.is_empty()).then(|| div().children(panels).into_any_element())
    }

    fn approval_card(&self, prompt: ApprovalPrompt, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::motion::LayoutMotionExt as _;
        let locale = self.locale();
        let approval_id = prompt.approval_id().to_string();
        let submitting = self
            .session_state
            .approval_submitting
            .contains(&approval_id);
        let error = self
            .session_state
            .approval_errors
            .get(&approval_id)
            .cloned();
        let shell = cx.entity();

        let content = match prompt {
            ApprovalPrompt::Questions { questions, .. } => {
                let flow = self.session_state.approval_flows.get(&approval_id)?;
                let index = flow.index.min(questions.len().saturating_sub(1));
                let question = questions.get(index)?;
                let answer = flow.answers.get(&index).cloned().unwrap_or_default();
                let hovering_non_selected = flow.active_row.is_some_and(|row| {
                    if let Some(option) = question.options.get(row) {
                        !answer.selected.contains(&option.label)
                    } else {
                        row == question.options.len() && answer.other.trim().is_empty()
                    }
                });
                let selection_transition = self
                    .session_state
                    .approval_selection_transitions
                    .get(&(approval_id.clone(), index))
                    .copied();
                let hover_background =
                    self.approval_hover_background(&approval_id, index, flow.active_row);
                let has_measured_hover = hover_background.is_some();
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
                                shell.update(cx, |shell, cx| {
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
                            .min_h(px(44.0))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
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
                                    hover_shell.update(cx, |shell, cx| {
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
                                    click_shell.update(cx, |shell, cx| {
                                        shell.header_focus_handle(format!("approval:{click_id}:row:{option_index}"), cx).focus(window, cx);
                                        shell.select_question_approval_option(&click_id, option_id, cx);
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
                                    .border_color(if selected {
                                        p::blue()
                                    } else {
                                        p::card_border()
                                    })
                                    .text_size(px(10.5))
                                    .text_color(if selected { p::blue() } else { p::muted() })
                                    .child(if selected {
                                        "✓".to_string()
                                    } else {
                                        (option_index + 1).to_string()
                                    }),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .text_color(p::text())
                                            .child(option.label.clone()),
                                    )
                                    .when(!option.description.is_empty(), |column| {
                                        column.child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(p::muted())
                                                .child(option.description.clone()),
                                        )
                                    }),
                            )
                            .child(div().flex_none().size(px(22.0)).flex().items_center().justify_center()
                                .child(icon("arrow-up", 13.0, p::muted()).tween_with("submit-arrow-scale",
                                    if active && !question.multi_select && !submitting { 1.0 } else { 0.6 },
                                    crate::motion::Motion::new(80, framer_spring_no_bounce_progress),
                                    |glyph, scale| glyph.with_transformation(Transformation::scale(gpui::size(scale, scale)))))
                                .tween_with("submit-arrow-opacity", if active && !question.multi_select && !submitting { 1.0 } else { 0.0 },
                                    crate::motion::Motion::new(if active { 80 } else { 60 }, framer_ease_out),
                                    |chip, opacity| chip.opacity(opacity)))
                            .into_any_element(),
                    );
                }

                if let Some(input) = self.session_state.approval_other_inputs.get(&approval_id) {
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
                                shell.update(cx, |shell, cx| {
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
                                    other_hover_shell.update(cx, |shell, cx| {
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
                                    other_click_shell.update(cx, |shell, cx| {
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
                                div()
                                    .mt(px(1.0))
                                    .size(px(20.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(5.0))
                                    .border_1()
                                    .border_color(p::card_border())
                                    .text_size(px(10.0))
                                    .text_color(p::muted())
                                    .child((question.options.len() + 1).to_string()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(13.0))
                                    .child(AnyView::from(input.clone())),
                            )
                            .when(
                                !question.multi_select && !answer.other.trim().is_empty(),
                                |row| {
                                    let submit_shell = shell.clone();
                                    let submit_id = approval_id.clone();
                                    row.child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "approval-other-submit-{approval_id}"
                                            )))
                                            .track_focus(&self.header_focus_handle(
                                                format!("approval:{approval_id}:other-submit"),
                                                cx,
                                            ))
                                            .relative()
                                            .child(self.approval_control_measurement(
                                                format!("approval:{approval_id}:other-submit"),
                                                cx,
                                            ))
                                            .focus_visible(|style| {
                                                p::focus_ring_style(style).bg(p::hover())
                                            })
                                            .size(px(24.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded_full()
                                            .when(!submitting, |button| {
                                                button
                                                    .cursor_pointer()
                                                    .hover(|style| style.bg(p::hover()))
                                            })
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                if !submitting {
                                                    submit_shell.update(cx, |shell, cx| {
                                                        shell.submit_question_other(&submit_id, cx)
                                                    });
                                                }
                                            })
                                            .child(icon("arrow-up", 14.0, p::muted())),
                                    )
                                },
                            )
                            .into_any_element(),
                    );
                }

                let back_id = approval_id.clone();
                let back_shell = shell.clone();
                let skip_id = approval_id.clone();
                let skip_shell = shell.clone();
                let continue_id = approval_id.clone();
                let continue_shell = shell.clone();
                let rows_hover_id = approval_id.clone();
                let rows_hover_shell = shell.clone();
                let has_answer = !answer.selected.is_empty() || !answer.other.trim().is_empty();
                let header = if question.header.trim().is_empty() {
                    format!("Question {} of {}", index + 1, questions.len())
                } else if questions.len() > 1 {
                    format!("{} · {} of {}", question.header, index + 1, questions.len())
                } else {
                    question.header.clone()
                };
                let origin = self.session_state.approval_row_geometries.get(&(
                    approval_id.clone(),
                    index,
                    0,
                ));
                let rect_for = |row: usize| {
                    let origin = origin?;
                    let rect = self.session_state.approval_row_geometries.get(&(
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
                let other_input = self.session_state.approval_other_inputs.get(&approval_id);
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
                    .mx(px(-9.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .on_hover(move |hovered, _window, cx| {
                        if !*hovered {
                            rows_hover_shell.update(cx, |shell, cx| {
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
                            shell.update(cx, |shell, cx| {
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
                    .px(px(16.0))
                    .pb(px(4.0))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .line_height(px(20.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(p::text())
                            .child(question.question.clone()),
                    )
                    .child(rows_container)
                    .child(measurement);
                let question_transition = self
                    .session_state
                    .approval_question_transitions
                    .get(&approval_id)
                    .copied()
                    .filter(|transition| transition.to_index == index);
                let question_region = match question_transition {
                    Some(transition) => {
                        let region = div()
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
                        .overflow_hidden()
                        .child(question_content)
                        .into_any_element(),
                };
                div()
                    .child(
                        div()
                            .px(px(16.0))
                            .pt(px(14.0))
                            .pb(px(8.0))
                            .text_size(px(11.5))
                            .text_color(p::muted())
                            .child(header),
                    )
                    .child(question_region)
                    .child(
                        div()
                            .relative()
                            .mt(px(5.0))
                            .h(px(42.0))
                            .border_t_1()
                            .border_color(p::card_border())
                            .flex()
                            .items_center()
                            .px(px(10.0))
                            .gap(px(6.0))
                            .children(self.surfaces.render(
                                format!("approval-back-{approval_id}"),
                                (index > 0).then_some(()),
                                Duration::from_millis(100),
                                |()| {
                                    div()
                                        .id(SharedString::from(format!(
                                            "approval-back-{approval_id}"
                                        )))
                                        .track_focus(&self.header_focus_handle(
                                            format!("approval:{approval_id}:back"),
                                            cx,
                                        ))
                                        .relative()
                                        .child(self.approval_control_measurement(
                                            format!("approval:{approval_id}:back"),
                                            cx,
                                        ))
                                        .focus_visible(|style| {
                                            p::focus_ring_style(style).bg(p::hover())
                                        })
                                        .px(px(9.0))
                                        .py(px(5.0))
                                        .rounded(px(5.0))
                                        .text_size(px(11.5))
                                        .cursor_pointer()
                                        .hover(|style| style.bg(p::hover()))
                                        .on_click(move |_event, _window, cx| {
                                            back_shell.update(cx, |shell, cx| {
                                                shell.back_question_approval(&back_id, cx)
                                            });
                                        })
                                        .child(self.text(T::FeedbackComposeBack))
                                        .question_button_motion(9.0)
                                        .animate_layout(
                                            "approval-back-layout",
                                            crate::motion::Motion::new(
                                                80,
                                                framer_spring_no_bounce_progress,
                                            ),
                                        )
                                        .into_any_element()
                                },
                            ))
                            .child(div().flex_1())
                            .child(
                                div()
                                    .id(SharedString::from(format!("approval-skip-{approval_id}")))
                                    .track_focus(&self.header_focus_handle(
                                        format!("approval:{approval_id}:skip"),
                                        cx,
                                    ))
                                    .relative()
                                    .child(self.approval_control_measurement(
                                        format!("approval:{approval_id}:skip"),
                                        cx,
                                    ))
                                    .focus_visible(|style| {
                                        p::focus_ring_style(style).bg(p::hover())
                                    })
                                    .px(px(9.0))
                                    .py(px(5.0))
                                    .rounded(px(5.0))
                                    .text_size(px(11.5))
                                    .text_color(p::muted())
                                    .when(!submitting, |button| {
                                        button.cursor_pointer().hover(|style| style.bg(p::hover()))
                                    })
                                    .on_click(move |_event, _window, cx| {
                                        if !submitting {
                                            skip_shell.update(cx, |shell, cx| {
                                                shell.skip_question_approval(&skip_id, cx)
                                            });
                                        }
                                    })
                                    .child(locale.text(M::OnboardingSkip))
                                    .animate_layout(
                                        "approval-skip-layout",
                                        crate::motion::Motion::new(
                                            80,
                                            framer_spring_no_bounce_progress,
                                        ),
                                    ),
                            )
                            .children(
                                self.surfaces.render(
                                    format!("approval-continue-{approval_id}"),
                                    question
                                        .multi_select
                                        .then_some(index + 1 == questions.len()),
                                    Duration::from_millis(100),
                                    |last_question| {
                                        div()
                                            .id(SharedString::from(format!(
                                                "approval-continue-{approval_id}"
                                            )))
                                            .track_focus(&self.header_focus_handle(
                                                format!("approval:{approval_id}:continue"),
                                                cx,
                                            ))
                                            .relative()
                                            .child(self.approval_control_measurement(
                                                format!("approval:{approval_id}:continue"),
                                                cx,
                                            ))
                                            .focus_visible(|style| {
                                                p::focus_ring_style(style).bg(p::hover())
                                            })
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .px(px(10.0))
                                            .py(px(5.0))
                                            .rounded(px(5.0))
                                            .bg(p::blue())
                                            .text_size(px(11.5))
                                            .text_color(p::primary_foreground())
                                            .when(!has_answer || submitting, |button| {
                                                button.opacity(0.45).cursor_not_allowed()
                                            })
                                            .when(has_answer && !submitting, |button| {
                                                button
                                                    .cursor_pointer()
                                                    .hover(|style| style.opacity(0.9))
                                            })
                                            .on_click(move |_event, _window, cx| {
                                                if has_answer && !submitting {
                                                    continue_shell.update(cx, |shell, cx| {
                                                        shell.continue_question_approval(
                                                            &continue_id,
                                                            cx,
                                                        )
                                                    });
                                                }
                                            })
                                            .child(if last_question {
                                                self.text(T::QuestionFinish)
                                            } else {
                                                self.text(T::RecoveryContinue)
                                            })
                                            .child(
                                                div()
                                                    .ml(px(8.0))
                                                    .text_size(px(10.0))
                                                    .opacity(0.7)
                                                    .child(secondary_shortcut("Enter")),
                                            )
                                            .question_button_motion(10.0)
                                            .animate_layout(
                                                "approval-continue-layout",
                                                crate::motion::Motion::new(
                                                    80,
                                                    framer_spring_no_bounce_progress,
                                                ),
                                            )
                                            .into_any_element()
                                    },
                                ),
                            ),
                    )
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
                                    click_shell.update(cx, |shell, cx| {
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
                            ),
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
                            .text_size(px(11.5))
                            .text_color(p::muted())
                            .child(locale.text(M::ApprovalRequired)),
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
                                            deny_shell.update(cx, |shell, cx| {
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
                                            approve_shell.update(cx, |shell, cx| {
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
        // horizontal inset so the card's edges line up with the composer.
        Some(
            div()
                .flex_none()
                .w_full()
                .pb(px(8.0))
                .child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .rounded(px(12.0))
                        .border_1()
                        .border_color(p::card_border())
                        .bg(p::card_bg())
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
}
