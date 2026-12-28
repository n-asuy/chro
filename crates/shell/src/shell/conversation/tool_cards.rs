use super::*;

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
        match action {
            backend_protocol::ActionType::PlanPresentation { plan } => card
                .font_family(p::FONT)
                .child(self.markdown_body(tab_id, plan, cx))
                .into_any_element(),
            backend_protocol::ActionType::TodoManagement { todos, .. } => {
                self.plan_card(tab_id, detail_key, todos, false, cx)
            }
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
                "変更で開く"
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
