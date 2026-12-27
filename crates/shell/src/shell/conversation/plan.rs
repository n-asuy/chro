//! A plan is a snapshot. Only the last snapshot of a user turn is pinned.
use super::*;
use backend_protocol::{ActionType, DisplayEntry, NormalizedEntryType, TodoItem};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Done,
    Active,
    Pending,
}

impl Step {
    pub(super) fn of(todo: &TodoItem) -> Self {
        match todo.status.as_str() {
            "completed" | "done" => Self::Done,
            "in_progress" | "active" => Self::Active,
            _ => Self::Pending,
        }
    }
}

pub(super) fn todos(entry: &DisplayEntry) -> Option<&[TodoItem]> {
    let NormalizedEntryType::ToolUse { action_type, .. } = &entry.normalized()?.entry_type else {
        return None;
    };
    match action_type.as_ref() {
        ActionType::TodoManagement { todos, .. } => Some(todos),
        _ => None,
    }
}

pub(super) fn done(items: &[TodoItem]) -> usize {
    items
        .iter()
        .filter(|item| Step::of(item) == Step::Done)
        .count()
}

pub(super) fn current(items: &[TodoItem]) -> Option<usize> {
    items
        .iter()
        .position(|item| Step::of(item) == Step::Active)
        .or_else(|| {
            items
                .iter()
                .position(|item| Step::of(item) == Step::Pending)
        })
        .or_else(|| items.len().checked_sub(1))
}

pub(super) fn title(locale: Locale) -> &'static str {
    if locale == Locale::Ja {
        "計画を更新"
    } else {
        "Updated plan"
    }
}

pub(super) fn summary(items: &[TodoItem], locale: Locale) -> String {
    let count = done(items);
    if locale == Locale::Ja {
        format!("· {count} 件完了")
    } else {
        format!("· {count} done")
    }
}

/// Assistant prose can split the work of one turn into several virtual rows.
pub(super) fn latest_in_row(rows: &[RichConversationRow], row: usize) -> Option<usize> {
    let RichConversationRowKind::ThinkingSteps { entries, .. } = &rows[row].kind else {
        return None;
    };
    let index = entries.iter().rposition(|e| todos(e).is_some())?;
    let superseded = rows[row + 1..]
        .iter()
        .take_while(|next| next.group_key == rows[row].group_key)
        .any(|next| match &next.kind {
            RichConversationRowKind::ThinkingSteps { entries, .. } => {
                entries.iter().any(|e| todos(e).is_some())
            }
            _ => false,
        });
    (!superseded).then_some(index)
}

pub(super) fn question_summary(
    arguments: Option<&serde_json::Value>,
    locale: Locale,
) -> Option<String> {
    let questions = arguments?.get("questions")?.as_array()?;
    let first = questions.first()?;
    let label = ["header", "question"].into_iter().find_map(|key| {
        first
            .get(key)?
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    })?;
    let more = questions.len() - 1;
    Some(if more == 0 {
        label.into()
    } else if locale == Locale::Ja {
        format!("{label} ほか {more} 件")
    } else {
        format!("{label} and {more} more")
    })
}

/// A missing fraction draws the dashed outline of a pending step.
pub(super) fn ring(size: f32, fraction: Option<f32>) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let center = bounds.center();
            let at = |t: f32| {
                let (sin, cos) = (t * std::f32::consts::TAU).sin_cos();
                let radius = px(size * 0.405);
                point(center.x + radius * sin, center.y - radius * cos)
            };
            let mut stroke = |end: f32, dashed: bool, width: f32, color: gpui::Rgba| {
                let mut path = gpui::PathBuilder::stroke(px(width));
                path.move_to(at(0.0));
                for i in 1..=60 {
                    let t = (i as f32 / 60.0).min(end);
                    if dashed && (i - 1) % 6 >= 3 {
                        path.move_to(at(t));
                    } else {
                        path.line_to(at(t));
                    }
                    if t >= end {
                        break;
                    }
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            };
            if let Some(fraction) = fraction {
                stroke(1.0, false, 1.6, p::card_border());
                if fraction > 0.0 {
                    stroke(fraction, false, 1.8, p::blue());
                }
            } else {
                stroke(1.0, true, 1.2, p::quiet_text());
            }
        },
    )
    .flex_none()
    .size(px(size))
    .into_any_element()
}

impl ChroShell {
    /// Unlike the new-session controls, a running session's branch and
    /// location are read-only. Omit them when there is no local checkout.
    pub(super) fn plan_environment(&self, tab_id: TabId, cx: &App) -> Option<Div> {
        if self.card_surface(tab_id).is_some() {
            return None;
        }
        let sessions = self.sessions.read(cx);
        let task = sessions.backend_task(self.task_id_for_tab(tab_id)?)?;
        let project = sessions
            .backend_projects()
            .iter()
            .find(|p| p.id == task.project_id && !p.is_general)?;
        let run = self.run_by_id(self.selected_run_id_for_tab(tab_id, cx)?, cx)?;
        if run.execution_mode != backend_protocol::ExecutionMode::Local {
            return None;
        }
        let branch = run.branch_name.as_ref().or(task.branch.as_ref())?;
        let worktree = run.workspace_path.as_deref()? != project.git_repo_path;
        let (glyph, label) = if worktree {
            ("git-fork", T::EnvironmentWorktreeLabel)
        } else {
            ("folder", T::EnvironmentLocalLabel)
        };
        Some(
            div()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .items_center()
                .px(px(8.0))
                .gap(px(8.0))
                .text_size(px(13.0))
                .text_color(p::text())
                .child(icon("git-branch", 14.0, p::muted()))
                .child(
                    div()
                        .min_w_0()
                        .max_w(px(180.0))
                        .truncate()
                        .child(branch.clone()),
                )
                .child(div().ml(px(10.0)).child(icon(glyph, 14.0, p::muted())))
                .child(div().flex_none().child(self.text(label))),
        )
    }

    pub(super) fn plan_progress(
        &self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.tab_is_sending(tab_id, cx) && self.composer_question_id(tab_id, cx).is_none() {
            return None;
        }
        let entries = self.projected_conversation_entries(tab_id, cx);
        let items = entries
            .iter()
            .rev()
            .take_while(|e| !e.is_user_message())
            .find_map(todos)?;
        let index = current(items)?;
        let name = items[index].content.clone();
        let prefix = if self.locale() == Locale::Ja {
            "ステップ"
        } else {
            "Step"
        };
        let shell = cx.weak_entity();
        Some(
            div()
                .id(SharedString::from(format!("plan-progress-{tab_id}")))
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(7.0))
                .px(px(8.0))
                .h(px(28.0))
                .rounded(px(7.0))
                .cursor_pointer()
                .hover(|style| style.bg(p::hover()))
                .text_size(px(13.0))
                .text_color(p::muted())
                .tooltip_text(cx, name.clone(), ui_core::MOTION.tooltip_delay)
                .on_click(move |event: &ClickEvent, _, cx| {
                    if event.standard_click() {
                        cx.stop_propagation();
                        let _ = shell.update(cx, |shell, cx| shell.jump_to_plan(tab_id, cx));
                    }
                })
                .child(ring(14.0, Some(done(items) as f32 / items.len() as f32)))
                .child(
                    div()
                        .flex_none()
                        .child(format!("{prefix} {} / {}", index + 1, items.len())),
                )
                .child(
                    div()
                        .min_w_0()
                        .max_w(px(300.0))
                        .truncate()
                        .text_color(p::quiet_text())
                        .child(name),
                )
                .into_any_element(),
        )
    }

    fn jump_to_plan(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        let rows = self.cached_rich_conversation_rows(
            tab_id,
            &self.projected_conversation_entries(tab_id, cx),
            true,
            cx,
        );
        let Some((row, key, entry, live)) = rows.iter().enumerate().rev().find_map(|(i, row)| {
            let RichConversationRowKind::ThinkingSteps {
                key, entries, live, ..
            } = &row.kind
            else {
                return None;
            };
            let entry = entries.iter().rev().find(|e| todos(e).is_some())?;
            Some((i, key, &entry.key, *live))
        }) else {
            return;
        };
        let views = &mut self.conversation_views;
        if live {
            views.work_disclosure.borrow_mut().set(key, true);
        } else {
            views
                .work_disclosure
                .borrow_mut()
                .set_pinned_open(key, true);
        }
        views.thinking_disclosure_transitions.remove(key);
        views
            .collapsed_step_entries
            .remove(&format!("plan:{entry}"));
        views.plan_generation = views.plan_generation.wrapping_add(1);
        let generation = views.plan_generation;
        views.plan_flash = Some((tab_id, entry.clone(), generation));
        views.plan_jump = Some(row);
        self.recompute_open_conversation_finds(cx);
        self.navigate_conversation_row(tab_id, row, cx);
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(850))
                .await;
            let _ = shell.update(cx, |shell, cx| {
                if shell.conversation_views.plan_generation == generation {
                    shell.conversation_views.plan_flash = None;
                    shell.conversation_views.plan_jump = None;
                    shell.notify_transcript_presentation(cx);
                }
            });
        })
        .detach();
    }

    /// The list navigates by virtual row. Once mounted, use the actual card
    /// offset to reach a plan following a long log within that same row.
    pub(super) fn plan_scroll_probe(
        &self,
        tab_id: TabId,
        row: usize,
        generation: u64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shell = cx.weak_entity();
        canvas(
            move |bounds, _, cx| {
                let shell = shell.clone();
                cx.defer(move |cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        let views = &mut shell.conversation_views;
                        if views.plan_generation != generation || views.plan_jump != Some(row) {
                            return;
                        }
                        let Some(view) = views.list_views.borrow().get(&tab_id).cloned() else {
                            return;
                        };
                        let state = view.read(cx).state.clone();
                        let Some(item) = state.bounds_for_item(row) else {
                            return;
                        };
                        views.plan_jump = None;
                        let gap = px(80.0);
                        if bounds.top() < state.viewport_bounds().top() + gap
                            || bounds.bottom() > state.viewport_bounds().bottom()
                        {
                            state.scroll_to(ListOffset {
                                item_ix: row,
                                offset_in_item: (bounds.top() - item.top() - gap).max(Pixels::ZERO),
                            });
                            view.update(cx, |view, cx| {
                                view.pending_navigation.set(None);
                                cx.notify();
                            });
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
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(status: &str) -> TodoItem {
        TodoItem {
            content: "step".into(),
            status: status.into(),
            priority: None,
        }
    }

    #[test]
    fn normalizes_provider_states_and_prefers_the_active_step() {
        let steps = ["completed", "later", "done", "active", "in_progress"].map(item);
        assert_eq!(
            steps.each_ref().map(Step::of),
            [
                Step::Done,
                Step::Pending,
                Step::Done,
                Step::Active,
                Step::Active
            ]
        );
        assert_eq!(current(&steps), Some(3));
        assert_eq!(current(&steps[..3]), Some(1));
        assert_eq!(current(&steps[..1]), Some(0));
        assert_eq!(current(&[]), None);
        assert_eq!(summary(&steps, Locale::Ja), "· 2 件完了");
        assert_eq!(summary(&steps, Locale::En), "· 2 done");
    }
    fn entry(i: usize, action: ActionType) -> DisplayEntry {
        DisplayEntry {
            key: format!("tool-{i}"),
            run_id: backend_protocol::RunId::from_uuid(Uuid::nil()),
            source_index: i,
            kind: backend_protocol::DisplayEntryKind::Normalized(Box::new(
                backend_protocol::NormalizedEntry {
                    timestamp: None,
                    entry_type: NormalizedEntryType::ToolUse {
                        tool_name: "tool".into(),
                        action_type: Box::new(action),
                        status: backend_protocol::NormalizedToolStatus::Success,
                    },
                    content: String::new(),
                    metadata: None,
                },
            ))
            .into(),
            wire: serde_json::Value::Null.into(),
        }
    }

    #[test]
    fn exploration_stops_at_edits_and_commands_and_counts_fetches() {
        use ActionType::*;
        let read = FileRead {
            path: "a.txt".into(),
        };
        let entries = [
            entry(
                0,
                Search {
                    query: "rooms".into(),
                },
            ),
            entry(1, read.clone()),
            entry(
                2,
                WebFetch {
                    url: "https://example.org".into(),
                },
            ),
            entry(
                3,
                FileEdit {
                    path: "b.txt".into(),
                    changes: vec![],
                },
            ),
            entry(4, read.clone()),
            entry(
                5,
                CommandRun {
                    command: "ls".into(),
                    description: None,
                    result: None,
                },
            ),
            entry(6, read),
        ];
        let runs = activity_runs(&entries);
        assert_eq!(
            runs.iter()
                .filter(|r| r.grouped())
                .map(|r| r.start..r.end)
                .collect::<Vec<_>>(),
            [0..3, 4..5, 6..7]
        );
        let summary = activity_group_summary(&entries[..3], true, Locale::En).unwrap();
        assert_eq!(summary.verb, "Explored");
        assert_eq!(summary.detail, "1 file, 2 searches");
        let ja = activity_group_summary(&entries[..3], false, Locale::Ja).unwrap();
        assert_eq!(
            format!("{}{}", ja.detail, ja.verb),
            "1 ファイル・2 件の検索を確認"
        );
    }

    #[test]
    fn only_last_plan_per_turn_survives_work_disclosure() {
        let snapshot = |i| {
            entry(
                i,
                ActionType::TodoManagement {
                    todos: vec![item("completed")],
                    operation: "write".into(),
                },
            )
        };
        let section = |key: &str, entries| RichConversationRow {
            group_key: key.into(),
            kind: RichConversationRowKind::ThinkingSteps {
                key: key.into(),
                entries,
                live: false,
                awaiting_approval: false,
                label: None,
            },
            search_text: String::new(),
            spacing_after: 0.0,
        };
        let rows = [
            section("one", vec![snapshot(0)]),
            section("one", vec![snapshot(1), snapshot(2)]),
            section("two", vec![snapshot(3)]),
        ];
        assert_eq!(latest_in_row(&rows, 0), None);
        assert_eq!(latest_in_row(&rows, 1), Some(1));
        assert_eq!(latest_in_row(&rows, 2), Some(0));
    }

    #[test]
    fn changes_count_hunks_and_writes_without_headers_or_phantom_newline() {
        use backend_protocol::FileChange::*;
        let changes = [
            Write {
                content: "abc\nxyz\n".into(),
            },
            Edit {
                unified_diff:
                    "--- a\n+++ b\n@@ -1 +1 @@\n--- old\n+++ new\n@@ -3 +3 @@\n-foo\n+bar\n+baz\n"
                        .into(),
                has_line_numbers: true,
            },
            Delete,
            Rename {
                new_path: "c".into(),
            },
        ];
        assert_eq!(edit_counts(&changes), (5, 2));
        assert_eq!(edit_counts(&[]), (0, 0));
    }

    #[test]
    fn question_uses_first_header_or_prompt_and_remaining_count() {
        let args = serde_json::json!({"questions":[{"header":"Notify","question":"How?"},{"header":"Time"}]});
        assert_eq!(
            question_summary(Some(&args), Locale::En).as_deref(),
            Some("Notify and 1 more")
        );
        let args = serde_json::json!({"questions":[{"header":" ","question":"通知方法"}]});
        assert_eq!(
            question_summary(Some(&args), Locale::Ja).as_deref(),
            Some("通知方法")
        );
        assert_eq!(question_summary(None, Locale::Ja), None);
    }
}
