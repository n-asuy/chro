use super::*;
use gpui::Rgba;

impl ChroShell {
    pub(super) fn previous_plan_step(
        &self,
        tab_id: TabId,
        entry: &backend_protocol::DisplayEntry,
        items: &[backend_protocol::TodoItem],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let expanded = self.activity_step_expanded(&entry.key, false);
        let detail = expanded.then(|| self.plan_card(tab_id, &entry.key, items, false, cx));
        self.activity_step(
            &entry.key,
            activity_step_verb(self.selectable_styled_text(tab_id, plan::title(self.locale())))
                .into_any_element(),
            activity_step_detail(
                self.selectable_styled_text_beside(tab_id, &plan::summary(items, self.locale())),
            )
            .into_any_element(),
            None,
            detail,
            true,
            expanded,
            crate::motion::Motion::new(150, tailwind_ease_out),
            cx,
        )
    }

    pub(super) fn plan_card(
        &self,
        tab_id: TabId,
        key: &str,
        items: &[backend_protocol::TodoItem],
        latest: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let toggle_key = format!("plan:{key}");
        let open = !latest || self.activity_step_expanded(&toggle_key, true);
        let flash = self
            .conversation_views
            .plan_flash
            .as_ref()
            .filter(|(tab, id, _)| *tab == tab_id && id == key);
        let header = div()
            .h(px(32.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_size(px(13.0))
            .text_color(p::muted())
            .child(icon("list", 14.0, p::quiet_text()))
            .child(self.selectable_styled_text(tab_id, plan::title(self.locale())))
            .child(div().flex_1());
        let header = if latest {
            let shell = cx.weak_entity();
            let group = SharedString::from(toggle_key.clone());
            header
                .id(group.clone())
                .group(group.clone())
                .cursor_pointer()
                .track_focus(&self.transcript_control_focus(&toggle_key, cx))
                .focus_visible(|style| p::focus_ring_style(style).bg(p::hover()))
                .on_click(move |event: &ClickEvent, _, cx| {
                    if transcript_control_click(event) {
                        cx.stop_propagation();
                        let _ = shell.update(cx, |shell, cx| {
                            shell.toggle_tool_detail(&toggle_key, open, cx)
                        });
                    }
                })
                .when(!open, |row| {
                    row.child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p::quiet_text())
                            .child(format!("{} / {}", plan::done(items), items.len())),
                    )
                })
                .child(
                    div()
                        .when(open, |chev| {
                            chev.opacity(0.0).group_hover(group, |s| s.opacity(1.0))
                        })
                        .child(crate::icons::disclosure_chevron(
                            open,
                            15.0,
                            p::quiet_text(),
                            crate::motion::Motion::new(150, tailwind_ease_out),
                        )),
                )
                .into_any_element()
        } else {
            header.into_any_element()
        };
        let mut card = div()
            .relative()
            .my(px(4.0))
            .when(!self.is_edge(), |card| {
                card.mx(px(-CONVERSATION_MESSAGE_PADDING_X))
            })
            .min_w_0()
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .border_1()
            .border_color(if flash.is_some() {
                p::blue()
            } else {
                p::card_border()
            })
            .px(px(CONVERSATION_CARD_PADDING_X))
            .font_family(p::FONT)
            .child(header);
        if open {
            card = card.pb(px(8.0)).child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .text_size(px(self.conversation_size(CONVERSATION_BODY_FONT_SIZE)))
                    .line_height(px(self.conversation_size(20.0)))
                    .children(items.iter().map(|item| {
                        use plan::Step;
                        let step = Step::of(item);
                        let (glyph, color) = match step {
                            Step::Done => (
                                icon("circle-check", 16.0, p::quiet_text()).into_any_element(),
                                p::quiet_text(),
                            ),
                            Step::Active => (plan::ring(16.0, Some(0.25)), p::text()),
                            Step::Pending => (plan::ring(16.0, None), p::muted()),
                        };
                        div()
                            .flex()
                            .items_start()
                            .gap(px(8.0))
                            .py(px(2.0))
                            .text_color(color)
                            .child(div().flex_none().mt(px(2.0)).child(glyph))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .when(step == Step::Done, |line| line.line_through())
                                    .child(self.selectable_styled_text(tab_id, &item.content)),
                            )
                    })),
            );
        }
        if let Some((_, _, generation)) = flash {
            if let Some(row) = self.conversation_views.plan_jump {
                card = card.child(self.plan_scroll_probe(tab_id, row, *generation, cx));
            }
        }
        card.into_any_element()
    }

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
        display: &backend_protocol::DisplayEntry,
        action: &backend_protocol::ActionType,
        detail: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let detail_key = &display.key;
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
        let structured = match action {
            backend_protocol::ActionType::Tool {
                result: Some(result),
                ..
            } => result_layout(&result.value),
            _ => None,
        };
        match action {
            backend_protocol::ActionType::PlanPresentation { plan } => card
                .font_family(p::FONT)
                .child(self.markdown_body(tab_id, plan, cx))
                .into_any_element(),
            backend_protocol::ActionType::TodoManagement { todos, .. } => {
                self.plan_card(tab_id, detail_key, todos, false, cx)
            }
            backend_protocol::ActionType::Tool {
                arguments,
                result: Some(result),
                ..
            } if structured.is_some() => div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .when_some(arguments.as_ref(), |column, value| {
                    column.child(
                        card.child(div().text_color(p::muted()).child(
                            self.selectable_styled_text(tab_id, self.text(T::ArgumentsLabel)),
                        ))
                        .child(self.structured_tool_value(tab_id, value)),
                    )
                })
                .children(structured.as_ref().map(|layout| {
                    self.tool_result_card(tab_id, detail_key, &result.value, layout, cx)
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
            backend_protocol::ActionType::FileEdit { path, changes } => {
                self.file_edit_card(tab_id, display, path, changes, cx)
            }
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

    /// The name the transcript gives a file a run's tool read or edited: see
    /// [`display_file_path`].
    pub(super) fn transcript_file_path(
        &self,
        run_id: backend_protocol::RunId,
        path: &str,
        cx: &App,
    ) -> String {
        let workspace = self
            .run_by_id(run_id, cx)
            .and_then(|run| run.workspace_path.as_deref());
        display_file_path(path, workspace, home_directory())
    }

    /// An edit step's card: a heading with the file's name and the way into
    /// the Changes view, then each change as numbered, coloured rows. The
    /// step line above already shows the path and the counts.
    fn file_edit_card(
        &self,
        tab_id: TabId,
        display: &backend_protocol::DisplayEntry,
        path: &str,
        changes: &[backend_protocol::FileChange],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let detail_key = &display.key;
        let run_id = display.run_id;
        let workspace = self
            .run_by_id(run_id, cx)
            .and_then(|run| run.workspace_path.as_deref());
        let target = workspace_relative_path(path, workspace)
            .unwrap_or(path)
            .to_owned();
        let shell = cx.weak_entity();
        let open_in_changes = div()
            .id(SharedString::from(format!("review-{detail_key}")))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.0))
            .px(px(8.0))
            .h(px(24.0))
            .rounded(px(5.0))
            .text_color(p::muted())
            .cursor_pointer()
            .hover(|s| s.bg(p::hover()).text_color(p::text()))
            .on_click(move |event: &ClickEvent, _, cx| {
                if transcript_control_click(event) {
                    cx.stop_propagation();
                    let _ = shell.update(cx, |shell, cx| {
                        if shell.is_edge() {
                            shell.open_edge_changes(run_id, cx);
                        } else {
                            shell.capture_panel_open = false;
                            let dock = &mut shell.workspace.chrome.right_dock;
                            dock.active_panel = Some(RightDockPanel::SourceControl);
                            dock.collapsed = false;
                            shell.open_review_diff(
                                backend_protocol::GitScope::Run(run_id),
                                Some(target.clone()),
                                cx,
                            );
                        }
                    });
                }
            })
            .child(icon("file-diff", 12.0, p::muted()))
            .child(if self.locale() == Locale::Ja {
                "「変更」で開く"
            } else {
                "Open in Changes"
            });
        let header = div()
            .h(px(FILE_EDIT_HEADER_HEIGHT))
            .pl(px(TERMINAL_CARD_PADDING_X))
            .pr(px(4.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .font_family(p::FONT)
            .text_size(px(12.0))
            .text_color(p::muted())
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(self.selectable_styled_text(tab_id, file_name_of(path))),
            )
            .child(div().flex_1())
            .child(open_in_changes);
        let dark = p::is_dark();
        let several = changes.len() > 1;
        div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .rounded(px(TERMINAL_CARD_RADIUS))
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .flex()
            .flex_col()
            .font_family(p::MONO_FONT)
            .text_size(px(TERMINAL_FONT_SIZE))
            .line_height(px(FILE_EDIT_LINE_HEIGHT))
            .child(header)
            .children(changes.iter().enumerate().map(|(index, change)| {
                let body = match file_change_note(path, change, self.locale()) {
                    Some(note) => div()
                        .px(px(TERMINAL_CARD_PADDING_X))
                        .py(px(4.0))
                        .text_color(p::muted())
                        .child(self.selectable_styled_text(tab_id, &note))
                        .into_any_element(),
                    None => {
                        let hunks = self
                            .diff_render_cache
                            .borrow_mut()
                            .patch(path, change, dark);
                        self.patch_rows(
                            tab_id,
                            SharedString::from(format!("file-change-{detail_key}-{index}")),
                            &hunks,
                        )
                    }
                };
                div()
                    .border_t_1()
                    .border_color(p::card_border())
                    .when(several, |section| {
                        section.child(
                            div()
                                .h(px(FILE_EDIT_LINE_HEIGHT))
                                .px(px(TERMINAL_CARD_PADDING_X))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .font_family(p::FONT)
                                .text_size(px(11.0))
                                .text_color(p::quiet_text())
                                .child(format!("{} / {}", index + 1, changes.len()))
                                .children(edit_count_labels(std::slice::from_ref(change))),
                        )
                    })
                    .child(body)
            }))
            .into_any_element()
    }

    /// A change's hunks as the Changes view draws rows: right-aligned line
    /// numbers, a `+`/`−` gutter, tinted additions and deletions, code in its
    /// syntax colours. Each hunk's code is one selectable text, so a copy
    /// keeps its blank lines; rows scroll sideways instead of wrapping.
    fn patch_rows(
        &self,
        tab_id: TabId,
        id: SharedString,
        hunks: &[crate::diff_model::HighlightedHunk],
    ) -> AnyElement {
        use crate::diff_model::DiffLineKind;
        let widest = hunks
            .iter()
            .flat_map(|hunk| &hunk.hunk.lines)
            .filter_map(|line| line.old_line.max(line.new_line))
            .max();
        let number_width = widest.map(|widest| {
            let digits = widest.to_string().len().max(2) as f32;
            digits * TERMINAL_FONT_SIZE * 0.62 + 16.0
        });
        // Rows are as wide as the widest line, so their tints reach the
        // end of every line when the card scrolls sideways.
        let columns = hunks
            .iter()
            .flat_map(|hunk| &hunk.hunk.lines)
            .map(|line| crate::diff_model::code_columns(&line.text))
            .max()
            .unwrap_or(0);
        let content_width = number_width.unwrap_or(0.0)
            + FILE_EDIT_GUTTER_WIDTH
            + columns as f32 * TERMINAL_FONT_SIZE * MONO_ADVANCE
            + TERMINAL_CARD_PADDING_X
            + 8.0;
        let row = || div().h(px(FILE_EDIT_LINE_HEIGHT)).flex_none();
        let rows = div()
            .w_full()
            .min_w(px(content_width))
            .py(px(4.0))
            .flex()
            .flex_col()
            .children(hunks.iter().enumerate().flat_map(|(index, hunk)| {
                let divider = hunk.hunk.divided(index).then(|| {
                    div()
                        .w_full()
                        .h(px(FILE_EDIT_LINE_HEIGHT))
                        .pl(px(number_width.unwrap_or(0.0) + FILE_EDIT_GUTTER_WIDTH))
                        .pr(px(12.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .bg(p::hover())
                        .whitespace_nowrap()
                        .text_color(p::quiet_text())
                        .child("\u{22ef}")
                        .children(
                            hunk.hunk
                                .heading
                                .clone()
                                .map(|heading| div().min_w_0().truncate().child(heading)),
                        )
                        .into_any_element()
                });
                let lines = &hunk.hunk.lines;
                let tint = |kind: DiffLineKind| match kind {
                    DiffLineKind::Addition => Some(p::success_alpha(0.11)),
                    DiffLineKind::Deletion => Some(p::error_bg()),
                    DiffLineKind::Context => None,
                };
                let runs = hunk
                    .spans
                    .iter()
                    .map(|span| {
                        (
                            span.range.clone(),
                            HighlightStyle {
                                color: Some(p::hex(span.color).into()),
                                ..Default::default()
                            },
                        )
                    })
                    .collect();
                let block =
                    div()
                        .relative()
                        .w_full()
                        .flex()
                        // Row tints behind the columns, as wide as the widest row.
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .size_full()
                                .flex()
                                .flex_col()
                                .children(lines.iter().map(|line| {
                                    row()
                                        .w_full()
                                        .when_some(tint(line.kind), |row, tint| row.bg(tint))
                                })),
                        )
                        .when_some(number_width, |block, width| {
                            block.child(
                                div()
                                    .flex_none()
                                    .w(px(width))
                                    .flex()
                                    .flex_col()
                                    .text_color(p::quiet_text())
                                    .children(lines.iter().map(|line| {
                                        let number = match line.kind {
                                            DiffLineKind::Deletion => line.old_line,
                                            _ => line.new_line,
                                        };
                                        row().pr(px(8.0)).flex().justify_end().child(
                                            number.map(|n| n.to_string()).unwrap_or_default(),
                                        )
                                    })),
                            )
                        })
                        .child(
                            div()
                                .flex_none()
                                .w(px(FILE_EDIT_GUTTER_WIDTH))
                                .flex()
                                .flex_col()
                                .children(lines.iter().map(|line| {
                                    let (marker, color) = match line.kind {
                                        DiffLineKind::Addition => ("+", p::added()),
                                        DiffLineKind::Deletion => ("\u{2212}", p::deleted()),
                                        DiffLineKind::Context => ("", p::quiet_text()),
                                    };
                                    row()
                                        .flex()
                                        .justify_center()
                                        .text_color(color)
                                        .child(marker)
                                })),
                        )
                        .child(
                            div()
                                .flex_none()
                                .pl(px(number_width.map_or(4.0, |_| 0.0)))
                                .pr(px(TERMINAL_CARD_PADDING_X))
                                .whitespace_nowrap()
                                .text_color(p::text())
                                .child(self.selectable_highlighted_text(tab_id, &hunk.text, runs)),
                        )
                        .into_any_element();
                divider.into_iter().chain(std::iter::once(block))
            }));
        div()
            .id(id)
            .w_full()
            // Code reads as typed: `!==` and `---` stay three characters.
            .font_features(gpui::FontFeatures(std::sync::Arc::new(vec![
                ("calt".into(), 0),
                ("liga".into(), 0),
            ])))
            .max_h(px(FILE_EDIT_MAX_HEIGHT))
            .overflow_scroll()
            .child(rows)
            .into_any_element()
    }
}

/// Rows of an edit card: the Changes view's height, so a row reads the same in both.
const FILE_EDIT_LINE_HEIGHT: f32 = 20.0;
const FILE_EDIT_HEADER_HEIGHT: f32 = 30.0;
const FILE_EDIT_GUTTER_WIDTH: f32 = 18.0;
/// The monospace face's advance, in ems.
const MONO_ADVANCE: f32 = 0.6;
/// Past this the rows scroll inside the card instead of growing the transcript.
const FILE_EDIT_MAX_HEIGHT: f32 = 320.0;

/// The text an edit card claims for selection and find, in the order it
/// paints it: the file's name, then each change's note or hunks.
pub(super) fn file_edit_card_segments(
    path: &str,
    changes: &[backend_protocol::FileChange],
    locale: Locale,
) -> Vec<(String, SegmentJoin)> {
    let mut segments = vec![(file_name_of(path).to_owned(), SegmentJoin::NewLine)];
    for change in changes {
        match file_change_note(path, change, locale) {
            Some(note) => segments.push((note, SegmentJoin::NewLine)),
            None => segments.extend(
                crate::diff_model::file_change_hunks(change)
                    .iter()
                    .map(|hunk| (hunk.text(), SegmentJoin::NewLine)),
            ),
        }
    }
    segments
}

pub(super) fn edit_count_labels(changes: &[backend_protocol::FileChange]) -> [Div; 2] {
    let (added, deleted) = edit_counts(changes);
    [
        (format!("+{added}"), p::added()),
        (format!("−{deleted}"), p::deleted()),
    ]
    .map(|(label, color)| {
        div()
            .flex_none()
            .font_family(p::FONT)
            .text_size(px(12.0))
            .text_color(color)
            .child(label)
    })
}

/// Rows a result table shows before its "show more" link.
const RESULT_ROWS_FOLDED: usize = 6;
/// Fields a result grid shows before its "show more" link.
const RESULT_FIELDS_FOLDED: usize = 12;
/// A record table keeps this many columns; the JSON view has the rest.
const RESULT_MAX_COLUMNS: usize = 8;
const RESULT_COLUMN_MIN_WIDTH: f32 = 56.0;
const RESULT_COLUMN_MAX_WIDTH: f32 = 320.0;
const RESULT_CELL_PADDING_X: f32 = 12.0;
const RESULT_TEXT_SIZE: f32 = 12.5;
const RESULT_BAR_HEIGHT: f32 = 38.0;
/// Past this the JSON view scrolls inside its card.
const RESULT_JSON_MAX_HEIGHT: f32 = 360.0;
/// Longest a nested value is shown inline before it is cut.
const RESULT_INLINE_JSON_LIMIT: usize = 120;

/// How strongly a status reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ResultTone {
    Neutral,
    Active,
    Success,
    Danger,
}

impl ResultTone {
    fn color(self) -> Rgba {
        match self {
            Self::Neutral => p::muted(),
            Self::Active => p::blue(),
            Self::Success => p::added(),
            Self::Danger => p::deleted(),
        }
    }

    /// A status's tone, read from the words statuses are written in.
    pub(super) fn of(status: &str) -> Self {
        let status = status.trim().to_lowercase();
        let has = |words: &[&str]| words.iter().any(|word| status.contains(word));
        if has(&[
            "fail", "error", "cancel", "block", "denied", "deny", "reject", "expire", "inactive",
            "disabled", "overdue",
        ]) {
            Self::Danger
        } else if status == "ok"
            || has(&[
                "done", "complete", "success", "succeed", "merged", "resolved", "closed", "active",
                "enabled", "approved", "passed", "paid", "listed", "live", "true",
            ])
        {
            Self::Success
        } else if has(&[
            "progress", "start", "running", "open", "pending", "review", "queue", "wait", "draft",
        ]) {
            Self::Active
        } else {
            Self::Neutral
        }
    }
}

/// One value of a tool result, in the form its grid shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ResultCell {
    Empty,
    Text(String),
    /// Identifiers and nested JSON, in the code face.
    Code(String),
    /// States and true/false.
    Badge(String, ResultTone),
    /// A list of short values, such as labels.
    Tags(Vec<String>),
    /// A value made readable (a timestamp in local time), with the value it
    /// came from beside it.
    Formatted {
        text: String,
        raw: String,
    },
}

impl ResultCell {
    /// The texts the cell claims for selection and find, in paint order.
    fn claims(&self) -> Vec<&str> {
        match self {
            Self::Empty => Vec::new(),
            Self::Text(text) | Self::Code(text) | Self::Badge(text, _) => vec![text],
            Self::Formatted { text, .. } => vec![text],
            Self::Tags(tags) => tags.iter().map(String::as_str).collect(),
        }
    }

    /// The width the cell needs on one line, padding included.
    fn width(&self) -> f32 {
        let text = match self {
            Self::Empty => 8.0,
            Self::Text(text) | Self::Formatted { text, .. } => {
                estimated_text_width(text, RESULT_TEXT_SIZE)
            }
            Self::Code(text) => text.chars().count() as f32 * RESULT_TEXT_SIZE * MONO_ADVANCE,
            Self::Badge(text, _) => estimated_text_width(text, 11.5) + 14.0,
            Self::Tags(tags) => tags
                .iter()
                .map(|tag| estimated_text_width(tag, 11.5) + 18.0)
                .sum(),
        };
        (text + RESULT_CELL_PADDING_X * 2.0).clamp(RESULT_COLUMN_MIN_WIDTH, RESULT_COLUMN_MAX_WIDTH)
    }
}

/// A one-line width estimate for text measured without a window: a full em
/// for CJK and full-width forms, narrower advances for Latin text.
fn estimated_text_width(text: &str, size: f32) -> f32 {
    text.chars()
        .map(|ch| match ch as u32 {
            0x1100..=0x115f
            | 0x2e80..=0xa4cf
            | 0xac00..=0xd7a3
            | 0xf900..=0xfaff
            | 0xfe30..=0xfe4f
            | 0xff00..=0xff60
            | 0xffe0..=0xffe6 => size,
            _ if ch.is_ascii_whitespace() => size * 0.35,
            _ if ch.is_ascii_uppercase() => size * 0.68,
            _ => size * 0.58,
        })
        .sum()
}

/// How a tool's JSON result reads at a glance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ResultLayout {
    /// A list of objects: one row each, one column per key. `total` is the
    /// count the result reports when it holds only a page of it.
    Records {
        columns: Vec<String>,
        rows: Vec<Vec<ResultCell>>,
        total: Option<u64>,
    },
    /// One object: its fields in a two-column grid, under its `id`.
    Fields {
        title: Option<String>,
        fields: Vec<(String, ResultCell)>,
    },
}

impl ResultLayout {
    /// The rows (records) or fields the folded card shows.
    fn folded_len(&self) -> usize {
        match self {
            Self::Records { rows, .. } => rows.len().min(RESULT_ROWS_FOLDED),
            Self::Fields { fields, .. } => fields.len().min(RESULT_FIELDS_FOLDED),
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Records { rows, .. } => rows.len(),
            Self::Fields { fields, .. } => fields.len(),
        }
    }

    /// The card bar's label: what the result holds.
    fn summary(&self, locale: Locale) -> String {
        let ja = locale == Locale::Ja;
        match self {
            Self::Records { rows, total, .. } => match (total, ja) {
                (Some(total), true) => format!("{total} 件のうち {} 件", rows.len()),
                (Some(total), false) => format!("{} of {total}", rows.len()),
                (None, true) => format!("{} 件", rows.len()),
                (None, false) if rows.len() == 1 => "1 item".to_owned(),
                (None, false) => format!("{} items", rows.len()),
            },
            Self::Fields {
                title: Some(title), ..
            } => title.clone(),
            Self::Fields { fields, .. } if ja => format!("{} 項目", fields.len()),
            Self::Fields { fields, .. } if fields.len() == 1 => "1 field".to_owned(),
            Self::Fields { fields, .. } => format!("{} fields", fields.len()),
        }
    }
}

/// The structured form of a tool result, or `None` when its JSON reads
/// better as JSON: a scalar, a list of scalars, or several lists side by side.
pub(super) fn result_layout(value: &serde_json::Value) -> Option<ResultLayout> {
    use serde_json::Value;
    match value {
        Value::String(text) => {
            let parsed = serde_json::from_str::<Value>(text.trim()).ok()?;
            (parsed.is_object() || parsed.is_array())
                .then(|| result_layout(&parsed))
                .flatten()
        }
        Value::Array(items) => result_records(items, None),
        Value::Object(map) => {
            let lists = map
                .values()
                .filter_map(Value::as_array)
                .filter(|items| is_record_list(items))
                .collect::<Vec<_>>();
            match lists.as_slice() {
                [items] => {
                    let total = ["totalCount", "total_count", "total", "count"]
                        .iter()
                        .find_map(|key| map.get(*key)?.as_u64())
                        .filter(|total| *total > items.len() as u64);
                    result_records(items, total)
                }
                [] => result_fields(map),
                _ => None,
            }
        }
        _ => None,
    }
}

fn is_record_list(items: &[serde_json::Value]) -> bool {
    !items.is_empty() && items.iter().all(serde_json::Value::is_object)
}

fn result_records(items: &[serde_json::Value], total: Option<u64>) -> Option<ResultLayout> {
    if !is_record_list(items) {
        return None;
    }
    let mut columns: Vec<String> = Vec::new();
    for item in items.iter().filter_map(serde_json::Value::as_object) {
        for key in item.keys() {
            if !columns.contains(key) {
                columns.push(key.clone());
            }
        }
    }
    columns.retain(|key| {
        items
            .iter()
            .any(|item| !matches!(item.get(key), None | Some(serde_json::Value::Null)))
    });
    columns.truncate(RESULT_MAX_COLUMNS);
    let rows = items
        .iter()
        .map(|item| {
            columns
                .iter()
                .map(|key| {
                    result_cell(
                        key,
                        item.get(key).unwrap_or(&serde_json::Value::Null),
                        false,
                    )
                })
                .collect()
        })
        .collect();
    Some(ResultLayout::Records {
        columns,
        rows,
        total,
    })
}

fn result_fields(map: &serde_json::Map<String, serde_json::Value>) -> Option<ResultLayout> {
    use serde_json::Value;
    let title = map.get("id").and_then(Value::as_str).map(str::to_owned);
    let mut fields = Vec::new();
    for (key, value) in map {
        if title.is_some() && key == "id" {
            continue;
        }
        match value {
            // A small object of plain values reads as dotted fields.
            Value::Object(inner)
                if !inner.is_empty()
                    && inner
                        .values()
                        .all(|value| !value.is_object() && !value.is_array()) =>
            {
                for (inner_key, inner_value) in inner {
                    fields.push((
                        format!("{key}.{inner_key}"),
                        result_cell(inner_key, inner_value, true),
                    ));
                }
            }
            _ => fields.push((key.clone(), result_cell(key, value, true))),
        }
    }
    (!fields.is_empty()).then_some(ResultLayout::Fields { title, fields })
}

fn is_status_key(key: &str) -> bool {
    let key = key.to_lowercase();
    matches!(
        key.as_str(),
        "status" | "state" | "phase" | "stage" | "conclusion" | "result" | "health" | "outcome"
    ) || key.ends_with("_status")
        || key.ends_with("status") && key.len() > "status".len()
        || key.ends_with("_state")
}

fn is_code_key(key: &str) -> bool {
    let lower = key.to_lowercase();
    matches!(
        lower.as_str(),
        "id" | "identifier" | "sha" | "key" | "slug" | "uuid" | "hash" | "ref"
    ) || lower.ends_with("_id")
        || lower.ends_with("_key")
        || (key.ends_with("Id") && key.len() > 2)
}

/// The name an object goes by, when it has one.
fn object_name(value: &serde_json::Value) -> Option<String> {
    let map = value.as_object()?;
    ["name", "title", "label", "login", "key", "id"]
        .iter()
        .find_map(|key| match map.get(*key)? {
            serde_json::Value::String(text) if !text.trim().is_empty() => Some(text.clone()),
            serde_json::Value::Number(number) => Some(number.to_string()),
            _ => None,
        })
}

fn scalar_text(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Number(number) => Some(number.to_string()),
        serde_json::Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// An RFC 3339 timestamp as the local month, day and time.
fn timestamp_label(text: &str) -> Option<String> {
    if text.len() < 20 || !text.contains('T') {
        return None;
    }
    let time = chrono::DateTime::parse_from_rfc3339(text).ok()?;
    Some(
        time.with_timezone(&chrono::Local)
            .format("%m/%d %H:%M")
            .to_string(),
    )
}

fn inline_json(value: &serde_json::Value) -> String {
    let text = value.to_string();
    if text.chars().count() <= RESULT_INLINE_JSON_LIMIT {
        return text;
    }
    let mut cut = text
        .chars()
        .take(RESULT_INLINE_JSON_LIMIT)
        .collect::<String>();
    cut.push('…');
    cut
}

/// `detailed` keeps the source of a reformatted value beside it, which the
/// field grid has room for and a table row does not.
fn result_cell(key: &str, value: &serde_json::Value, detailed: bool) -> ResultCell {
    use serde_json::Value;
    match value {
        Value::Null => ResultCell::Empty,
        Value::Bool(flag) => ResultCell::Badge(
            flag.to_string(),
            if *flag {
                ResultTone::Success
            } else {
                ResultTone::Neutral
            },
        ),
        Value::Number(number) => ResultCell::Text(number.to_string()),
        Value::String(text) if text.trim().is_empty() => ResultCell::Empty,
        Value::String(text) => {
            if is_status_key(key) && text.chars().count() <= 40 {
                return ResultCell::Badge(text.clone(), ResultTone::of(text));
            }
            if let Some(time) = timestamp_label(text) {
                return if detailed {
                    ResultCell::Formatted {
                        text: time,
                        raw: text.clone(),
                    }
                } else {
                    ResultCell::Text(time)
                };
            }
            if is_code_key(key) {
                ResultCell::Code(text.clone())
            } else {
                ResultCell::Text(text.clone())
            }
        }
        Value::Array(items) if items.is_empty() => ResultCell::Empty,
        Value::Array(items) => {
            let names = items
                .iter()
                .filter_map(|item| scalar_text(item).or_else(|| object_name(item)))
                .collect::<Vec<_>>();
            if names.len() == items.len() {
                ResultCell::Tags(names)
            } else {
                ResultCell::Code(inline_json(value))
            }
        }
        Value::Object(map) => match object_name(value) {
            Some(name) if is_status_key(key) => {
                // A state object carries its category apart from its name.
                let tone = map
                    .get("type")
                    .and_then(Value::as_str)
                    .map(ResultTone::of)
                    .filter(|tone| *tone != ResultTone::Neutral)
                    .unwrap_or_else(|| ResultTone::of(&name));
                ResultCell::Badge(name, tone)
            }
            Some(name) => ResultCell::Text(name),
            None => ResultCell::Code(inline_json(value)),
        },
    }
}

/// The text a folded result card claims, mirroring
/// [`ChroShell::tool_result_card`] in its default table view: each row opens
/// a line and its cells follow on it; each field's name and value open one
/// line each.
pub(super) fn tool_result_segments(layout: &ResultLayout) -> Vec<(String, SegmentJoin)> {
    fn line(claims: Vec<&str>, segments: &mut Vec<(String, SegmentJoin)>) {
        for (index, text) in claims.into_iter().enumerate() {
            let join = if index == 0 {
                SegmentJoin::NewLine
            } else {
                SegmentJoin::SameLine
            };
            segments.push((text.to_owned(), join));
        }
    }
    let mut segments = Vec::new();
    match layout {
        ResultLayout::Records { columns, rows, .. } => {
            line(columns.iter().map(String::as_str).collect(), &mut segments);
            for row in rows.iter().take(layout.folded_len()) {
                line(
                    row.iter().flat_map(ResultCell::claims).collect(),
                    &mut segments,
                );
            }
        }
        ResultLayout::Fields { fields, .. } => {
            for (key, cell) in fields.iter().take(layout.folded_len()) {
                line(vec![key], &mut segments);
                line(cell.claims(), &mut segments);
            }
        }
    }
    segments
}

/// A result as indented JSON, reading through JSON that arrived as a string.
fn result_json(value: &serde_json::Value) -> String {
    let parsed = value
        .as_str()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text.trim()).ok());
    serde_json::to_string_pretty(parsed.as_ref().unwrap_or(value))
        .unwrap_or_else(|_| value.to_string())
}

/// Colour runs for pretty-printed JSON: keys, strings and literals.
fn json_highlights(text: &str) -> Vec<(Range<usize>, HighlightStyle)> {
    let color = |color: Rgba| HighlightStyle {
        color: Some(color.into()),
        ..Default::default()
    };
    let bytes = text.as_bytes();
    let mut runs = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'"' => {
                let start = index;
                index += 1;
                while index < bytes.len() && bytes[index] != b'"' {
                    index += if bytes[index] == b'\\' { 2 } else { 1 };
                }
                index = (index + 1).min(bytes.len());
                let key = text[index..].trim_start().starts_with(':');
                runs.push((
                    start..index,
                    color(if key {
                        p::shell_program()
                    } else {
                        p::shell_argument()
                    }),
                ));
            }
            b'-' | b'0'..=b'9' | b't' | b'f' | b'n' => {
                let start = index;
                while index < bytes.len()
                    && !matches!(bytes[index], b',' | b'\n' | b' ' | b']' | b'}')
                {
                    index += 1;
                }
                runs.push((start..index, color(p::shell_number())));
            }
            _ => index += 1,
        }
    }
    runs
}

impl ChroShell {
    pub(super) fn set_tool_result_raw(&mut self, key: &str, raw: bool, cx: &mut Context<Self>) {
        let views = &mut self.conversation_views.raw_tool_results;
        let changed = if raw {
            views.insert(key.to_owned())
        } else {
            views.remove(key)
        };
        if changed {
            self.recompute_open_conversation_finds(cx);
            cx.notify();
        }
    }

    fn toggle_tool_result_rows(&mut self, key: &str, cx: &mut Context<Self>) {
        let rows = &mut self.conversation_views.expanded_tool_results;
        if !rows.remove(key) {
            rows.insert(key.to_owned());
        }
        self.recompute_open_conversation_finds(cx);
        cx.notify();
    }

    /// Claims `text` as the next selectable segment: the first of a line on a
    /// line of its own, the rest beside it.
    fn result_claim(&self, tab_id: TabId, text: &str, first: &mut bool) -> StyledText {
        if std::mem::take(first) {
            self.selectable_styled_text(tab_id, text)
        } else {
            self.selectable_styled_text_beside(tab_id, text)
        }
    }

    fn result_cell_element(
        &self,
        tab_id: TabId,
        cell: &ResultCell,
        first: &mut bool,
        wrap: bool,
    ) -> AnyElement {
        let badge = |text: StyledText, color: Rgba| {
            let mut border = color;
            border.a *= 0.45;
            div()
                .flex_none()
                .h(px(20.0))
                .px(px(6.0))
                .rounded(px(5.0))
                .border_1()
                .border_color(border)
                .flex()
                .items_center()
                .text_size(px(11.5))
                .text_color(color)
                .child(text)
        };
        match cell {
            ResultCell::Empty => div()
                .text_color(p::quiet_text())
                .child("–")
                .into_any_element(),
            ResultCell::Text(text) => div()
                .min_w_0()
                .when(!wrap, |cell| {
                    cell.overflow_hidden().line_clamp(1).text_ellipsis()
                })
                .child(self.result_claim(tab_id, text, first))
                .into_any_element(),
            ResultCell::Code(text) => div()
                .min_w_0()
                .when(!wrap, |cell| {
                    cell.overflow_hidden().line_clamp(1).text_ellipsis()
                })
                .font_family(p::MONO_FONT)
                .text_size(px(11.5))
                .text_color(p::muted())
                .child(self.result_claim(tab_id, text, first))
                .into_any_element(),
            ResultCell::Badge(text, tone) => {
                badge(self.result_claim(tab_id, text, first), tone.color()).into_any_element()
            }
            ResultCell::Tags(tags) => div()
                .min_w_0()
                .flex()
                .flex_wrap()
                .gap(px(4.0))
                .children(
                    tags.iter()
                        .map(|tag| badge(self.result_claim(tab_id, tag, first), p::muted())),
                )
                .into_any_element(),
            ResultCell::Formatted { text, raw } => div()
                .min_w_0()
                .flex()
                .flex_wrap()
                .items_baseline()
                .gap_x(px(6.0))
                .child(self.result_claim(tab_id, text, first))
                .child(
                    div()
                        .font_family(p::MONO_FONT)
                        .text_size(px(11.0))
                        .text_color(p::quiet_text())
                        .child(raw.clone()),
                )
                .into_any_element(),
        }
    }

    /// A tool result drawn by its shape: a list of objects as a table, one
    /// object as a field grid. The bar on top switches to the raw JSON and
    /// copies it.
    pub(super) fn tool_result_card(
        &self,
        tab_id: TabId,
        key: &str,
        value: &serde_json::Value,
        layout: &ResultLayout,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ja = self.locale() == Locale::Ja;
        let raw = self.conversation_views.raw_tool_results.contains(key);
        let expanded = self.conversation_views.expanded_tool_results.contains(key);
        let copy_key = format!("tool-result:{key}");
        let copied = self
            .conversation_views
            .copied_messages
            .contains_key(&copy_key);
        let json = result_json(value);

        let toggle = div()
            .flex_none()
            .flex()
            .p(px(2.0))
            .rounded(px(7.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::surface_secondary())
            .children(
                [
                    ("table", self.text(T::EdgePanelTable), false),
                    ("json", "JSON", true),
                ]
                .map(|(slug, label, json_view)| {
                    let on = raw == json_view;
                    let shell = cx.weak_entity();
                    let key = key.to_owned();
                    div()
                        .id(SharedString::from(format!("tool-result-view-{slug}-{key}")))
                        .debug_selector({
                            let selector = format!("tool-result-view-{slug}-{key}");
                            move || selector
                        })
                        .h(px(22.0))
                        .px(px(10.0))
                        .rounded(px(5.0))
                        .flex()
                        .items_center()
                        .text_size(px(12.0))
                        .cursor_pointer()
                        .when(on, |segment| {
                            segment
                                .bg(p::card_bg())
                                .text_color(p::text())
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .shadow(p::raised_shadows())
                        })
                        .when(!on, |segment| {
                            segment
                                .text_color(p::muted())
                                .hover(|style| style.text_color(p::text()))
                        })
                        .on_click(move |event: &ClickEvent, _window, cx| {
                            if !transcript_control_click(event) {
                                return;
                            }
                            cx.stop_propagation();
                            let _ = shell.update(cx, |shell, cx| {
                                shell.set_tool_result_raw(&key, json_view, cx);
                            });
                        })
                        .child(label)
                }),
            );
        let copy = {
            let shell = cx.weak_entity();
            let text = json.clone();
            div()
                .id(SharedString::from(format!("tool-result-copy-{key}")))
                .debug_selector(|| format!("tool-result-copy-{key}"))
                .flex_none()
                .size(px(26.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.0))
                .cursor_pointer()
                .hover(|style| style.bg(p::hover()))
                .tooltip_text(
                    cx,
                    if copied {
                        self.text(T::Copied)
                    } else if ja {
                        "JSON をコピー"
                    } else {
                        "Copy JSON"
                    },
                    ui_core::MOTION.tooltip_dense_delay,
                )
                .on_click(move |event: &ClickEvent, _window, cx| {
                    if !event.standard_click() {
                        return;
                    }
                    cx.stop_propagation();
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    let copy_key = copy_key.clone();
                    let _ = shell.update(cx, |shell, cx| shell.mark_message_copied(copy_key, cx));
                })
                .child(icon(
                    if copied { "check" } else { "copy" },
                    14.0,
                    if copied { p::added() } else { p::muted() },
                ))
        };
        let summary_is_code = matches!(layout, ResultLayout::Fields { title: Some(_), .. });
        let bar = div()
            .h(px(RESULT_BAR_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.0))
            .pl(px(RESULT_CELL_PADDING_X))
            .pr(px(6.0))
            .border_b_1()
            .border_color(p::card_border())
            .text_size(px(12.0))
            .text_color(p::muted())
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .when(summary_is_code, |label| {
                        label.font_family(p::MONO_FONT).text_size(px(11.5))
                    })
                    .child(layout.summary(self.locale())),
            )
            .child(toggle)
            .child(copy);

        let body = if raw {
            div()
                .id(SharedString::from(format!("tool-result-json-{key}")))
                .debug_selector(|| format!("tool-result-json-{key}"))
                .max_h(px(RESULT_JSON_MAX_HEIGHT))
                .overflow_y_scroll()
                .px(px(RESULT_CELL_PADDING_X))
                .py(px(8.0))
                .font_family(p::MONO_FONT)
                .text_size(px(TERMINAL_FONT_SIZE))
                .line_height(px(TERMINAL_LINE_HEIGHT))
                .whitespace_normal()
                .child(self.selectable_highlighted_text(tab_id, &json, json_highlights(&json)))
                .into_any_element()
        } else {
            let shown = if expanded {
                layout.len()
            } else {
                layout.folded_len()
            };
            let grid = match layout {
                ResultLayout::Records { columns, rows, .. } => {
                    self.result_records_grid(tab_id, key, columns, &rows[..shown])
                }
                ResultLayout::Fields { fields, .. } => {
                    self.result_fields_grid(tab_id, &fields[..shown])
                }
            };
            let hidden = layout.len() - layout.folded_len();
            let more = (hidden > 0).then(|| {
                let shell = cx.weak_entity();
                let toggle_key = key.to_owned();
                div()
                    .id(SharedString::from(format!("tool-result-more-{key}")))
                    .debug_selector(|| format!("tool-result-more-{key}"))
                    .h(px(32.0))
                    .px(px(RESULT_CELL_PADDING_X))
                    .flex()
                    .items_center()
                    .border_t_1()
                    .border_color(p::card_border())
                    .text_size(px(12.0))
                    .text_color(p::blue())
                    .cursor_pointer()
                    .hover(|style| style.bg(p::hover()))
                    .on_click(move |event: &ClickEvent, _window, cx| {
                        if !transcript_control_click(event) {
                            return;
                        }
                        cx.stop_propagation();
                        let _ = shell.update(cx, |shell, cx| {
                            shell.toggle_tool_result_rows(&toggle_key, cx);
                        });
                    })
                    .child(match (expanded, ja) {
                        (true, _) => self.text(T::TranscriptShowLess).to_owned(),
                        (false, true) => format!("残り {hidden} 件を表示"),
                        (false, false) => format!("Show {hidden} more"),
                    })
            });
            div()
                .flex()
                .flex_col()
                .child(grid)
                .children(more)
                .into_any_element()
        };
        div()
            .id(SharedString::from(format!("tool-result-{key}")))
            .debug_selector(|| format!("tool-result-{key}"))
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .rounded(px(8.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .flex()
            .flex_col()
            .font_family(p::FONT)
            .text_color(p::text())
            .child(bar)
            .child(body)
            .into_any_element()
    }

    fn result_records_grid(
        &self,
        tab_id: TabId,
        key: &str,
        columns: &[String],
        rows: &[Vec<ResultCell>],
    ) -> AnyElement {
        let widths = columns
            .iter()
            .enumerate()
            .map(|(column, name)| {
                rows.iter()
                    .filter_map(|row| row.get(column))
                    .map(ResultCell::width)
                    .fold(
                        (estimated_text_width(name, 11.5) + RESULT_CELL_PADDING_X * 2.0)
                            .clamp(RESULT_COLUMN_MIN_WIDTH, RESULT_COLUMN_MAX_WIDTH),
                        f32::max,
                    )
            })
            .collect::<Vec<_>>();
        let total = widths.iter().sum::<f32>();
        let mut first = true;
        let header = div()
            .flex()
            .border_b_1()
            .border_color(p::card_border())
            .children(columns.iter().zip(&widths).map(|(name, width)| {
                div()
                    .flex_none()
                    .w(px(*width))
                    .px(px(RESULT_CELL_PADDING_X))
                    .py(px(7.0))
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(p::muted())
                    .overflow_hidden()
                    .line_clamp(1)
                    .text_ellipsis()
                    .child(self.result_claim(tab_id, name, &mut first))
            }));
        let last = rows.len().saturating_sub(1);
        let body = rows.iter().enumerate().map(|(index, row)| {
            let mut first = true;
            div()
                .flex()
                .items_center()
                .when(index != last, |line| {
                    line.border_b_1().border_color(p::card_border())
                })
                .children(row.iter().zip(&widths).map(|(cell, width)| {
                    div()
                        .flex_none()
                        .w(px(*width))
                        .min_h(px(34.0))
                        .px(px(RESULT_CELL_PADDING_X))
                        .py(px(6.0))
                        .flex()
                        .items_center()
                        .child(self.result_cell_element(tab_id, cell, &mut first, false))
                }))
        });
        div()
            .id(SharedString::from(format!("tool-result-table-{key}")))
            .debug_selector(|| format!("tool-result-table-{key}"))
            .w_full()
            .min_w_0()
            .flex()
            .horizontal_scroll()
            .text_size(px(RESULT_TEXT_SIZE))
            .child(
                div()
                    .flex_none()
                    .min_w_full()
                    .w(px(total))
                    .flex()
                    .flex_col()
                    .child(header)
                    .children(body),
            )
            .into_any_element()
    }

    fn result_fields_grid(&self, tab_id: TabId, fields: &[(String, ResultCell)]) -> AnyElement {
        let rows = fields.chunks(2).count();
        let pairs = fields.chunks(2).enumerate().map(|(row, pair)| {
            div()
                .flex()
                .when(row + 1 != rows, |line| {
                    line.border_b_1().border_color(p::card_border())
                })
                .children((0..2).map(|column| {
                    let field = pair.get(column);
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(RESULT_CELL_PADDING_X))
                        .py(px(9.0))
                        .when(column == 0, |cell| {
                            cell.border_r_1().border_color(p::card_border())
                        })
                        .when_some(field, |cell, (key, value)| {
                            let mut first = true;
                            let label = self.result_claim(tab_id, key, &mut first);
                            let mut first = true;
                            cell.flex()
                                .flex_col()
                                .gap(px(3.0))
                                .child(
                                    div()
                                        .font_family(p::MONO_FONT)
                                        .text_size(px(11.0))
                                        .text_color(p::quiet_text())
                                        .child(label),
                                )
                                .child(div().text_size(px(13.0)).flex().items_center().child(
                                    self.result_cell_element(tab_id, value, &mut first, true),
                                ))
                        })
                }))
        });
        div().flex().flex_col().children(pairs).into_any_element()
    }
}

#[cfg(test)]
mod result_layout_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_page_of_records_becomes_a_table_with_its_reported_total() {
        let value = json!({
            "issues": [
                {"identifier": "ACME-12", "title": "Fix the sign-in redirect", "state": {"name": "In progress", "type": "started"}, "labels": ["desktop"], "updatedAt": null},
                {"identifier": "ACME-9", "title": "Add table copy", "state": {"name": "Todo", "type": "unstarted"}, "labels": [], "updatedAt": null}
            ],
            "pageInfo": {"hasNextPage": true},
            "totalCount": 12
        });
        let Some(ResultLayout::Records {
            columns,
            rows,
            total,
        }) = result_layout(&value)
        else {
            panic!("records");
        };
        assert_eq!(
            columns,
            ["identifier", "title", "state", "labels"],
            "an all-null column is dropped"
        );
        assert_eq!(total, Some(12));
        assert_eq!(rows[0][0], ResultCell::Code("ACME-12".into()));
        assert_eq!(
            rows[0][2],
            ResultCell::Badge("In progress".into(), ResultTone::Active)
        );
        assert_eq!(rows[0][3], ResultCell::Tags(vec!["desktop".into()]));
        assert_eq!(rows[1][3], ResultCell::Empty);
        let layout = result_layout(&value).unwrap();
        assert_eq!(layout.summary(Locale::Ja), "12 件のうち 2 件");
        assert_eq!(layout.summary(Locale::En), "2 of 12");
    }

    #[test]
    fn one_object_becomes_fields_under_its_id_with_nested_values_dotted() {
        let value = json!({
            "id": "price_acme",
            "unit_amount": 4980,
            "recurring": {"interval": "month", "interval_count": 1},
            "active": true,
            "created": "2026-12-28T09:12:44Z"
        });
        let Some(ResultLayout::Fields { title, fields }) = result_layout(&value) else {
            panic!("fields");
        };
        assert_eq!(title.as_deref(), Some("price_acme"));
        let keys = fields
            .iter()
            .map(|(key, _)| key.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            keys,
            [
                "unit_amount",
                "recurring.interval",
                "recurring.interval_count",
                "active",
                "created"
            ]
        );
        assert_eq!(
            fields[3].1,
            ResultCell::Badge("true".into(), ResultTone::Success)
        );
        let ResultCell::Formatted { raw, .. } = &fields[4].1 else {
            panic!("a timestamp keeps its source");
        };
        assert_eq!(raw, "2026-12-28T09:12:44Z");
    }

    #[test]
    fn json_wrapped_in_a_string_is_read_and_plain_values_stay_json() {
        let wrapped = serde_json::Value::String(r#"[{"name":"alice","role":"owner"}]"#.into());
        assert!(matches!(
            result_layout(&wrapped),
            Some(ResultLayout::Records { .. })
        ));
        assert_eq!(result_layout(&json!("plain text")), None);
        assert_eq!(result_layout(&json!([1, 2, 3])), None);
        assert_eq!(
            result_layout(&json!({"a": [{"x": 1}], "b": [{"y": 2}]})),
            None
        );
    }

    #[test]
    fn status_tones_read_the_words_statuses_use() {
        assert_eq!(ResultTone::of("failed"), ResultTone::Danger);
        assert_eq!(ResultTone::of("inactive"), ResultTone::Danger);
        assert_eq!(ResultTone::of("completed"), ResultTone::Success);
        assert_eq!(ResultTone::of("in_progress"), ResultTone::Active);
        assert_eq!(ResultTone::of("medium"), ResultTone::Neutral);
    }

    #[test]
    fn the_mirror_claims_the_folded_rows_a_line_each() {
        let rows = (0..9)
            .map(|index| json!({"name": format!("row {index}"), "status": "open"}))
            .collect::<Vec<_>>();
        let layout = result_layout(&serde_json::Value::Array(rows)).unwrap();
        let segments = tool_result_segments(&layout);
        assert_eq!(
            join_row_segments(&segments).lines().collect::<Vec<_>>(),
            [
                "name status",
                "row 0 open",
                "row 1 open",
                "row 2 open",
                "row 3 open",
                "row 4 open",
                "row 5 open"
            ]
        );
    }

    #[test]
    fn json_highlighting_tells_keys_from_values() {
        let text = "{\n  \"name\": \"alice\",\n  \"count\": 3\n}";
        let runs = json_highlights(text);
        let spans = runs
            .iter()
            .map(|(range, _)| &text[range.clone()])
            .collect::<Vec<_>>();
        assert_eq!(spans, ["\"name\"", "\"alice\"", "\"count\"", "3"]);
        assert_ne!(runs[0].1.color, runs[1].1.color);
    }
}
