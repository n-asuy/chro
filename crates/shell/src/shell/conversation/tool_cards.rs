use super::*;

impl ChroShell {
    pub(super) fn plan_presentation_card(
        &self,
        tab_id: TabId,
        key: &str,
        plan: &str,
        status: &backend_protocol::NormalizedToolStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let expanded = self.activity_step_expanded(key, false);
        let tone = match status {
            backend_protocol::NormalizedToolStatus::Denied { .. } => p::deleted(),
            backend_protocol::NormalizedToolStatus::TimedOut => p::warning(),
            _ => p::blue(),
        };
        let mut background = tone;
        background.a = 0.06;
        let shell = cx.weak_entity();
        let toggle_key = key.to_string();
        let focus = self.transcript_control_focus(&format!("plan-{key}"), cx);
        div()
            .w_full()
            .rounded(px(5.0))
            .border_1()
            .border_color(tone)
            .bg(background)
            .flex()
            .flex_col()
            .child(
                div()
                    .id(SharedString::from(format!("plan-card-{key}")))
                    .track_focus(&focus)
                    .focus_visible(|style| p::focus_ring_style(style).bg(p::hover()))
                    .flex()
                    .items_center()
                    .px(px(12.0))
                    .py(px(6.0))
                    .gap(px(6.0))
                    .cursor_pointer()
                    .text_color(tone)
                    .on_click(move |event: &ClickEvent, _, cx| {
                        if transcript_control_click(event) {
                            let _ = shell.update(cx, |shell, cx| {
                                shell.toggle_tool_detail(&toggle_key, expanded, cx)
                            });
                        }
                    })
                    .child(
                        div()
                            .flex_1()
                            .child(self.selectable_styled_text(tab_id, self.text(T::PlanLabel))),
                    )
                    .child(crate::icons::disclosure_chevron(
                        expanded,
                        14.0,
                        tone,
                        crate::motion::Motion::new(150, tailwind_ease_out),
                    )),
            )
            .when(expanded, |card| {
                card.child(
                    div()
                        .px(px(12.0))
                        .py(px(8.0))
                        .child(self.markdown_body(tab_id, plan, cx)),
                )
            })
            .into_any_element()
    }

    fn structured_tool_value(&self, tab_id: TabId, value: &serde_json::Value) -> AnyElement {
        match value {
            serde_json::Value::String(text) => {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(text.trim()) {
                    if parsed.is_object() || parsed.is_array() {
                        return self.structured_tool_value(tab_id, &parsed);
                    }
                }
                if let Some((heading, rest)) = text.split_once('\n') {
                    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(rest.trim()) {
                        if parsed.is_object() || parsed.is_array() {
                            return div()
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .child(self.selectable_styled_text(tab_id, heading))
                                .child(self.structured_tool_value(tab_id, &parsed))
                                .into_any_element();
                        }
                    }
                }
            }
            serde_json::Value::Object(values) if !values.is_empty() => {
                return div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .children(values.iter().map(|(key, value)| {
                        div()
                            .flex()
                            .items_start()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .w(px(88.0))
                                    .flex_none()
                                    .text_color(p::muted())
                                    .child(self.selectable_styled_text(tab_id, key)),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .child(self.structured_tool_value(tab_id, value)),
                            )
                    }))
                    .into_any_element();
            }
            serde_json::Value::Array(values) if !values.is_empty() => {
                return div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .children(values.iter().map(|value| {
                        div()
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(p::card_border())
                            .px(px(8.0))
                            .py(px(4.0))
                            .child(self.structured_tool_value(tab_id, value))
                    }))
                    .into_any_element();
            }
            _ => {}
        }
        div()
            .w_full()
            .whitespace_normal()
            .child(self.selectable_styled_text(tab_id, &pretty_json(value)))
            .into_any_element()
    }

    pub(super) fn tool_detail_card(
        &self,
        tab_id: TabId,
        detail_key: &str,
        action: &backend_protocol::ActionType,
        detail: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let card = div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .rounded(px(TERMINAL_CARD_RADIUS))
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .px(px(TERMINAL_CARD_PADDING_X))
            .py(px(TERMINAL_CARD_PADDING_Y))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .font_family(p::MONO_FONT)
            .text_size(px(TERMINAL_FONT_SIZE))
            .line_height(px(TERMINAL_LINE_HEIGHT));
        match action {
            backend_protocol::ActionType::PlanPresentation { plan } => card
                .font_family(p::FONT)
                .child(self.markdown_body(tab_id, plan, cx))
                .into_any_element(),
            backend_protocol::ActionType::TodoManagement { todos, .. } => card
                .child(
                    div()
                        .text_color(p::muted())
                        .child(self.selectable_styled_text(tab_id, self.text(T::TodosLabel))),
                )
                .children(todos.iter().map(|todo| {
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.0))
                        .py(px(4.0))
                        .child(div().w(px(16.0)).child(if todo.status == "done" {
                            "✓"
                        } else {
                            "○"
                        }))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .child(self.selectable_styled_text(tab_id, &todo.content)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_color(p::muted())
                                .child(self.selectable_styled_text(tab_id, &todo.status)),
                        )
                }))
                .into_any_element(),
            backend_protocol::ActionType::Tool {
                arguments, result, ..
            } => card
                .when_some(arguments.as_ref(), |card, value| {
                    card.child(
                        div().text_color(p::muted()).child(
                            self.selectable_styled_text(tab_id, self.text(T::ArgumentsLabel)),
                        ),
                    )
                    .child(self.structured_tool_value(tab_id, value))
                })
                .when_some(result.as_ref(), |card, result| {
                    card.child(
                        div()
                            .text_color(p::muted())
                            .child(self.selectable_styled_text(tab_id, self.text(T::ResultLabel))),
                    )
                    .child(self.structured_tool_value(tab_id, &result.value))
                })
                .into_any_element(),
            backend_protocol::ActionType::FileEdit { path, changes } => card
                .children(changes.iter().enumerate().map(|(index, change)| {
                    let (header, body, tone) = match change {
                        backend_protocol::FileChange::Write { content } => {
                            (format!("+ {path}"), content.as_str(), p::added())
                        }
                        backend_protocol::FileChange::Delete => (
                            format!("− {} {path}", self.text(T::DeletedFileLabel)),
                            "",
                            p::deleted(),
                        ),
                        backend_protocol::FileChange::Rename { new_path } => {
                            (format!("→ {path} → {new_path}"), "", p::blue())
                        }
                        backend_protocol::FileChange::Edit { unified_diff, .. } => {
                            (path.clone(), unified_diff.as_str(), p::muted())
                        }
                    };
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_color(tone)
                                .child(self.selectable_styled_text(tab_id, &header)),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "file-change-{detail_key}-{index}"
                                )))
                                .max_h(px(256.0))
                                .overflow_scroll()
                                .children(body.lines().map(|line| {
                                    let color = if line.starts_with('+') && !line.starts_with("+++")
                                    {
                                        p::added()
                                    } else if line.starts_with('-') && !line.starts_with("---") {
                                        p::deleted()
                                    } else if line.starts_with("@@") {
                                        p::muted()
                                    } else {
                                        p::text()
                                    };
                                    div()
                                        .text_color(color)
                                        .when(color == p::added() || color == p::deleted(), |row| {
                                            row.bg({
                                                let mut bg = color;
                                                bg.a = 0.1;
                                                bg
                                            })
                                        })
                                        .child(self.selectable_styled_text(tab_id, line))
                                })),
                        )
                }))
                .into_any_element(),
            backend_protocol::ActionType::CommandRun {
                command, result, ..
            } => {
                let (text, highlights) = shell_command_text(command);
                card.child(
                    div()
                        .line_height(px(TERMINAL_COMMAND_LINE_HEIGHT))
                        .pb(px(TERMINAL_COMMAND_GAP))
                        .child(self.selectable_highlighted_text(tab_id, &text, highlights)),
                )
                .when_some(result.as_ref(), |card, result| {
                    let output = result.output.as_deref().map(str::trim_end);
                    let status = result.exit_status.as_ref().map(|status| match status {
                        backend_protocol::CommandExitStatus::ExitCode { code } => self
                            .locale()
                            .original_text(T::CommandExitCodeLabel)
                            .replace("{code}", &code.to_string()),
                        backend_protocol::CommandExitStatus::Success { success } => self
                            .text(if *success {
                                T::StatusSuccess
                            } else {
                                T::StatusFailed
                            })
                            .to_string(),
                    });
                    card.when_some(output, |card, output| {
                        card.child(
                            div()
                                .id(SharedString::from(format!("command-output-{detail_key}")))
                                .max_h(px(256.0))
                                .overflow_y_scroll()
                                .whitespace_normal()
                                .child(self.selectable_styled_text(
                                    tab_id,
                                    if output.is_empty() {
                                        self.text(T::EmptyCommandOutput)
                                    } else {
                                        output
                                    },
                                )),
                        )
                    })
                    .when_some(status, |card, status| {
                        card.child(
                            div()
                                .text_color(p::muted())
                                .child(self.selectable_styled_text(tab_id, &status)),
                        )
                    })
                })
                .into_any_element()
            }
            _ => card
                .child(
                    div()
                        .whitespace_normal()
                        .child(self.selectable_styled_text(tab_id, detail)),
                )
                .into_any_element(),
        }
    }
}
