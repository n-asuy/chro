//! Plan snapshots, activity summaries and the live plan above the composer.
use super::layout::Steps;
use super::rows::{rotated_icon, GUTTER};
use super::{Row, SessionScreen};
use crate::services::conversation::{Entry, EntryKind};
use crate::theme::{Palette, TextStyle, TextStyled, ThemeExt};
use crate::ui::icon;
use gpui::{canvas, div, point, prelude::*, px, AnyElement, Context, SharedString};
use log_types::{ActionType, TodoItem};
use std::time::Duration;

pub(super) const PROGRESS_HEIGHT: f32 = 36.;

pub(super) struct PlanJump {
    id: String,
    pending: bool,
    _flash: gpui::Task<()>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Done,
    Active,
    Pending,
}

fn state(item: &TodoItem) -> Step {
    match item.status.as_str() {
        "completed" | "done" => Step::Done,
        "in_progress" | "active" => Step::Active,
        _ => Step::Pending,
    }
}

pub(super) fn done(items: &[TodoItem]) -> usize {
    items
        .iter()
        .filter(|item| state(item) == Step::Done)
        .count()
}

fn current(items: &[TodoItem]) -> Option<usize> {
    items
        .iter()
        .position(|item| state(item) == Step::Active)
        .or_else(|| items.iter().position(|item| state(item) == Step::Pending))
        .or_else(|| items.len().checked_sub(1))
}

fn action(entry: &Entry) -> Option<&ActionType> {
    match &entry.kind {
        EntryKind::Tool(tool) => Some(&tool.action),
        _ => None,
    }
}

pub(super) fn todos(entry: &Entry) -> Option<&[TodoItem]> {
    match action(entry)? {
        ActionType::TodoManagement { todos, .. } => Some(todos),
        _ => None,
    }
}

pub(super) fn explores(entry: &Entry) -> bool {
    matches!(
        action(entry),
        Some(ActionType::FileRead { .. } | ActionType::Search { .. } | ActionType::WebFetch { .. })
    )
}

pub(super) fn groups(entries: &[Entry]) -> impl Iterator<Item = &[Entry]> {
    entries.chunk_by(|a, b| explores(a) && explores(b))
}

fn explored(entries: &[Entry]) -> String {
    let files = entries
        .iter()
        .filter(|entry| matches!(action(entry), Some(ActionType::FileRead { .. })))
        .count();
    let searches = entries.len() - files;
    let mut parts = Vec::new();
    if files > 0 {
        parts.push(format!("{files} file{}", if files == 1 { "" } else { "s" }));
    }
    if searches > 0 {
        parts.push(format!(
            "{searches} search{}",
            if searches == 1 { "" } else { "es" }
        ));
    }
    parts.join(", ")
}

impl Steps {
    /// A waiting timeline stays folded: the card in the composer's place
    /// stands for what is asked.
    pub(super) fn expanded_by_default(&self) -> bool {
        self.running
            && self.entries.iter().any(|entry| {
                explores(entry)
                    || matches!(
                        action(entry),
                        Some(ActionType::FileEdit { .. } | ActionType::TodoManagement { .. })
                    )
            })
    }

    pub(super) fn pinned_plan(&self) -> Option<(&str, &[TodoItem])> {
        let entry = self.entries.get(self.latest_plan?)?;
        Some((&entry.id, todos(entry)?))
    }
}

pub(super) fn live_plan(rows: &[Row]) -> Option<(&Steps, &str, &[TodoItem])> {
    rows.iter()
        .rev()
        .take_while(|row| !row.opens_turn())
        .find_map(|row| {
            let Row::Steps { steps, .. } = row else {
                return None;
            };
            let (id, items) = steps.pinned_plan()?;
            steps.running.then_some((steps, id, items))
        })
}

pub(super) fn exploration(
    screen: &SessionScreen,
    row: usize,
    entries: &[Entry],
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    let key = entries[0].id.clone();
    let open = screen.memory.explorations_open.contains(&key);
    let header = div()
        .id(SharedString::from(format!("explore-{key}")))
        .flex()
        .items_center()
        .gap(px(6.))
        .min_h(px(40.))
        .text_style(TextStyle::new(14.))
        .text_color(p.t300)
        .child("Explored")
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(p.t400)
                .child(explored(entries)),
        )
        .child(rotated_icon(
            "chevron-right",
            14.,
            p.t400,
            if open {
                std::f32::consts::FRAC_PI_2
            } else {
                0.
            },
        ))
        .on_click(cx.listener(move |this, _, _, cx| {
            // Expanding a group while following the stream must not push
            // the disclosure and first files above the viewport.
            if !open {
                this.list.pause_following_tail();
            }
            this.toggle(
                row,
                |memory| super::rows::toggle_set(&mut memory.explorations_open, key.clone()),
                cx,
            );
        }));
    div()
        .flex()
        .flex_col()
        .child(header)
        .when(open, |column| {
            column.child(
                div()
                    .pl(px(14.))
                    .flex()
                    .flex_col()
                    .children(entries.iter().filter_map(|entry| {
                        let EntryKind::Tool(tool) = &entry.kind else {
                            return None;
                        };
                        Some(super::rows::tool_row_view(screen, row, &entry.id, tool, cx))
                    })),
            )
        })
        .into_any_element()
}

/// None denotes a dashed pending step. A solid arc starts at twelve o'clock.
fn ring(size: f32, fraction: Option<f32>, p: &Palette) -> AnyElement {
    let (track, accent, muted) = (p.border, p.primary, p.t400);
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let center = bounds.center();
            let at = |t: f32| {
                let (sin, cos) = (t * std::f32::consts::TAU).sin_cos();
                let radius = px(size * 0.405);
                point(center.x + radius * sin, center.y - radius * cos)
            };
            let mut stroke = |end: f32, dashed: bool, width: f32, color: gpui::Hsla| {
                let mut path = gpui::PathBuilder::stroke(px(width));
                path.move_to(at(0.));
                for i in 1..=60 {
                    let t = (i as f32 / 60.).min(end);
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
                stroke(1., false, 1.6, track);
                if fraction > 0. {
                    stroke(fraction, false, 1.8, accent);
                }
            } else {
                stroke(1., true, 1.2, muted);
            }
        },
    )
    .flex_none()
    .size(px(size))
    .into_any_element()
}

pub(super) fn plan(
    screen: &SessionScreen,
    id: &str,
    items: &[TodoItem],
    latest: bool,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    if !latest {
        return div()
            .flex()
            .items_center()
            .min_h(px(36.))
            .gap(px(6.))
            .text_style(TextStyle::new(14.))
            .text_color(p.t300)
            .child(icon("list", 14., p.t400))
            .child(format!("Updated plan · {} done", done(items)))
            .into_any_element();
    }
    let jump = screen.plan_jump.as_ref().filter(|jump| jump.id == id);
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_none()
        .my(px(4.))
        .rounded(px(12.))
        .border_1()
        .border_color(if jump.is_some() { p.primary } else { p.border })
        .px(px(12.))
        .pb(px(10.))
        .child(
            div()
                .flex()
                .items_center()
                .h(px(36.))
                .gap(px(6.))
                .text_style(TextStyle::new(13.))
                .text_color(p.t300)
                .child(icon("list", 14., p.t400))
                .child("Updated plan"),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(items.iter().map(|item| {
                    let step = state(item);
                    let (glyph, color) = match step {
                        Step::Done => {
                            (icon("circle-check", 16., p.t400).into_any_element(), p.t400)
                        }
                        Step::Active => (ring(16., Some(0.25), &p), p.fg),
                        Step::Pending => (ring(16., None, &p), p.t300),
                    };
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .text_style(TextStyle::new(14.5).line_height(20. / 14.5))
                        .text_color(color)
                        .child(div().flex_none().mt(px(2.)).child(glyph))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .when(step == Step::Done, |line| line.line_through())
                                .child(item.content.clone()),
                        )
                })),
        )
        .when(jump.is_some_and(|jump| jump.pending), |card| {
            card.child(scroll_probe(id.to_owned(), cx))
        })
        .into_any_element()
}

// A list row can contain hundreds of tools before the plan. Once mounted,
// adjust by the card's actual distance from the pinned prompt.
fn scroll_probe(id: String, cx: &Context<SessionScreen>) -> AnyElement {
    let screen = cx.weak_entity();
    canvas(
        move |bounds, window, cx| {
            let screen = screen.clone();
            let id = id.clone();
            window.defer(cx, move |_, cx| {
                screen
                    .update(cx, |screen, cx| {
                        let Some(jump) = screen
                            .plan_jump
                            .as_mut()
                            .filter(|jump| jump.pending && jump.id == id)
                        else {
                            return;
                        };
                        jump.pending = false;
                        let edge = screen.list.viewport_bounds().top()
                            + screen.covered_top()
                            + px(super::rows::PINNED_MAX_HEIGHT + 12.);
                        screen.list.scroll_by(bounds.top() - edge);
                        cx.notify();
                    })
                    .ok();
            });
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

pub(super) fn progress(
    screen: &SessionScreen,
    cx: &mut Context<SessionScreen>,
) -> Option<AnyElement> {
    let (steps, id, items) = live_plan(&screen.rows)?;
    let index = current(items)?;
    let p = cx.palette().clone();
    let key = steps.id.clone();
    let id = id.to_owned();
    Some(
        div()
            .id("plan-progress")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(7.))
            .pl(px(GUTTER))
            .pr(px(10.))
            .bg(p.bg)
            .h(px(PROGRESS_HEIGHT))
            .text_style(TextStyle::new(13.))
            .text_color(p.t200)
            .child(ring(14., Some(done(items) as f32 / items.len() as f32), &p))
            .child(
                div()
                    .flex_none()
                    .child(format!("Step {} / {}", index + 1, items.len())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(p.t400)
                    .child(items[index].content.clone()),
            )
            .when(!screen.list.is_following_tail(), |bar| {
                bar.child(
                    div()
                        .id("jump-to-latest")
                        .flex_none()
                        .size(px(PROGRESS_HEIGHT))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon("arrow-down", 16., p.primary))
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.follow_tail(cx);
                        })),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.plan_jump = Some(PlanJump {
                    id: id.clone(),
                    pending: true,
                    _flash: cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(850))
                            .await;
                        this.update(cx, |this, cx| {
                            this.plan_jump = None;
                            cx.notify();
                        })
                        .ok();
                    }),
                });
                this.jump_to(&key, cx);
            }))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::conversation::ToolUse;
    use log_types::{FileChange, ToolStatus};

    fn item(status: &str) -> TodoItem {
        TodoItem {
            content: "Step".into(),
            status: status.into(),
            priority: None,
        }
    }

    #[test]
    fn status_aliases_and_fallback_positions() {
        let items = [
            "completed",
            "done",
            "other",
            "pending",
            "active",
            "in_progress",
        ]
        .map(item);
        assert_eq!(
            items.each_ref().map(state),
            [
                Step::Done,
                Step::Done,
                Step::Pending,
                Step::Pending,
                Step::Active,
                Step::Active
            ]
        );
        assert_eq!(done(&items), 2);
        assert_eq!(current(&items), Some(4));
        assert_eq!(current(&items[..4]), Some(2));
        assert_eq!(current(&items[..2]), Some(1));
        assert_eq!(current(&[]), None);
    }

    #[test]
    fn edits_and_commands_end_exploration_even_between_single_reads() {
        let read = ActionType::FileRead {
            path: "src/test.rs".into(),
        };
        let entries = [
            ActionType::Search {
                query: "test".into(),
            },
            read.clone(),
            ActionType::WebFetch { url: "url".into() },
            ActionType::FileEdit {
                path: "src/test.rs".into(),
                changes: vec![],
            },
            read.clone(),
            ActionType::CommandRun {
                command: "ls".into(),
                description: None,
                result: None,
            },
            read,
        ]
        .map(|action| Entry {
            id: String::new(),
            run_id: String::new(),
            timestamp: None,
            kind: EntryKind::Tool(Box::new(ToolUse {
                name: String::new(),
                action,
                status: ToolStatus::Success,
                content: String::new(),
            })),
        });
        let grouped = groups(&entries).collect::<Vec<_>>();
        assert_eq!(
            grouped.iter().map(|g| g.len()).collect::<Vec<_>>(),
            [3, 1, 1, 1, 1]
        );
        assert_eq!(explored(grouped[0]), "1 file, 2 searches");
        assert_eq!(explored(grouped[2]), "1 file");
        assert_eq!(explored(&entries[..1]), "1 search");
    }

    #[test]
    fn counts_written_lines_and_diff_content_even_when_it_looks_like_a_header() {
        let changes = [
            FileChange::Write {
                content: "one\ntwo\n".into(),
            },
            FileChange::Edit {
                unified_diff: "--- a/x\n+++ b/x\n@@ -1 +1 @@\n--- old\n+++ new\n+extra".into(),
                has_line_numbers: true,
            },
            FileChange::Edit {
                unified_diff: "-old\n+new".into(),
                has_line_numbers: false,
            },
            FileChange::Delete,
            FileChange::Rename {
                new_path: "path".into(),
            },
        ];
        assert_eq!(super::super::layout::edit_counts(&changes), (5, 2));
    }
}
