//! The sessions this one relates to, as they stand now, and where the
//! conversation shows them: the sessions a turn delegated, the point a
//! continued session branched off, and where this one was continued.
use super::layout::{self, first_non_empty_line, Segment};
use super::prompt_content::PromptContent;
use super::rows::{message_time, rotated_icon, GUTTER};
use super::SessionScreen;
use crate::screens::sessions::layout::{fold_finished, shared_outcome, RunState};
use crate::services::conversation::{BranchPoint, ForkPoint, Reference, Relation, RunTime};
use crate::services::sessions::SessionSummary;
use crate::theme::{TextStyle, TextStyled, ThemeExt, FAMILY, MONO_FAMILY};
use crate::ui::{glyphs, icon};
use chrono::{DateTime, Utc};
use gpui::{
    div, prelude::*, px, AnyElement, Context, Hsla, IntoElement, SharedString, StyledText, TextRun,
};
use std::collections::HashMap;

/// A related session, read from this session's side.
#[derive(Clone, Debug, PartialEq)]
pub struct Relative {
    pub id: String,
    pub title: String,
    pub relation: Relation,
    pub state: RunState,
    /// The latest turn's executor wire name.
    pub agent: Option<String>,
    pub updated_at: DateTime<Utc>,
    pub turn_started: Option<DateTime<Utc>>,
    /// When the relation came about.
    pub since: DateTime<Utc>,
    pub fork: Option<ForkPoint>,
}

impl Relative {
    fn of_held(session: &SessionSummary) -> Self {
        Self {
            id: session.id.clone(),
            title: session.display_title().to_owned(),
            relation: Relation::DelegatedTo,
            state: RunState::of(session),
            agent: session.last_executor.clone(),
            updated_at: session.updated_at,
            turn_started: None,
            since: session.created_at,
            fork: None,
        }
    }
}

/// The related sessions by relation; delegated ones waiting on the user
/// first, then those at work, then the latest finished. What the session list
/// holds is newer than what the references were read with, and names each
/// session's delegator now.
pub fn relatives<'a>(
    session_id: &str,
    references: &[Reference],
    held: impl Iterator<Item = &'a SessionSummary>,
) -> Vec<Relative> {
    let held: HashMap<&str, &SessionSummary> = held.map(|s| (s.id.as_str(), s)).collect();
    let delegates_here =
        |session: &SessionSummary| session.delegated_from_id.as_deref() == Some(session_id);
    let mut rows: Vec<Relative> = references
        .iter()
        .filter_map(|reference| {
            let Reference::Session {
                session,
                relation,
                since,
                fork,
            } = reference
            else {
                return None;
            };
            let read = Relative {
                id: session.id.clone(),
                title: session.title.clone(),
                relation: *relation,
                state: RunState::derive(
                    &session.status,
                    session.is_running,
                    session.awaiting_input,
                ),
                agent: session.agent.clone(),
                updated_at: session.updated_at,
                turn_started: session.turn_started,
                since: *since,
                fork: fork.clone(),
            };
            let Some(live) = held.get(session.id.as_str()) else {
                return Some(read);
            };
            let relation = match relation {
                _ if delegates_here(live) => Relation::DelegatedTo,
                Relation::DelegatedTo if live.delegated_from_id.is_some() => return None,
                relation => *relation,
            };
            Some(Relative {
                relation,
                turn_started: read.turn_started,
                since: read.since,
                fork: read.fork,
                ..Relative::of_held(live)
            })
        })
        .collect();
    let mut unread: Vec<&SessionSummary> = held
        .values()
        .copied()
        .filter(|s| s.id != session_id && delegates_here(s) && rows.iter().all(|r| r.id != s.id))
        .collect();
    unread.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    rows.extend(unread.into_iter().map(Relative::of_held));
    rows.sort_by_key(|row| {
        let standing = match row.state {
            _ if row.relation != Relation::DelegatedTo => (0, None),
            RunState::NeedsInput => (0, None),
            RunState::Running => (1, None),
            RunState::Pending => (2, None),
            _ => (3, Some(std::cmp::Reverse(row.updated_at))),
        };
        (row.relation, standing)
    });
    rows
}

/// The sessions with `relation`, in their order.
pub fn with(relatives: &[Relative], relation: Relation) -> impl Iterator<Item = &Relative> {
    relatives.iter().filter(move |r| r.relation == relation)
}

/// How many delegated sessions wait on the user, are at work, and exist.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DelegationCounts {
    pub waiting: usize,
    pub working: usize,
    pub total: usize,
}

impl DelegationCounts {
    pub fn of(relatives: &[Relative]) -> Self {
        let mut counts = Self::default();
        for session in with(relatives, Relation::DelegatedTo) {
            counts.total += 1;
            match session.state {
                RunState::NeedsInput => counts.waiting += 1,
                RunState::Running => counts.working += 1,
                _ => {}
            }
        }
        counts
    }
}

/// The sessions delegated while a turn's run was at work.
pub fn delegated_during(relatives: &[Relative], run: &RunTime) -> Vec<Relative> {
    with(relatives, Relation::DelegatedTo)
        .filter(|s| s.since >= run.started && run.completed.is_none_or(|end| s.since <= end))
        .cloned()
        .collect()
}

/// Where a turn shows what it delegated: after what it did up to the last
/// delegation, so the row keeps its place while the turn goes on. Entries
/// that carry no time put it above the final reply.
pub fn delegated_position(turn: &layout::Turn, delegated: &[Relative]) -> usize {
    let last = delegated.iter().map(|s| s.since).max();
    let written = |segment: &Segment| match segment {
        Segment::Entry(entry) => entry.timestamp,
        Segment::Steps(steps) => steps.entries.first().and_then(|e| e.timestamp),
        Segment::Decision(decision) => decision.timestamp,
    };
    turn.segments
        .iter()
        .position(|segment| written(segment) > last)
        .or_else(|| {
            turn.segments.iter().position(|segment| {
                written(segment).is_none() && turn.last_assistant.as_deref() == Some(segment.id())
            })
        })
        .unwrap_or(turn.segments.len())
}

/// `Delegated 4 sessions`
fn delegated_heading(count: usize) -> String {
    format!(
        "Delegated {count} {}",
        if count == 1 { "session" } else { "sessions" }
    )
}

/// The sessions a turn delegated, each with how it stands; a tap opens it.
/// Finished ones past the first fold into the sheet that lists them all.
pub fn delegated_row(
    screen: &SessionScreen,
    row: usize,
    key: &str,
    sessions: &[Relative],
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    let open = !screen.memory.delegations_closed.contains(key);
    let finished: Vec<bool> = sessions.iter().map(|s| s.state.is_finished()).collect();
    let shown = fold_finished(&finished);
    let folded: Vec<&Relative> = sessions
        .iter()
        .zip(&shown)
        .filter_map(|(session, shown)| (!shown).then_some(session))
        .collect();
    let toggled = key.to_owned();
    let line = |id: String| {
        div()
            .id(SharedString::from(id))
            .min_h(px(30.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .text_style(TextStyle::new(13.5))
            .active(|s| s.opacity(0.6))
    };
    let rows =
        sessions
            .iter()
            .zip(shown)
            .filter(|(_, shown)| *shown)
            .map(|(session, _)| {
                let id = session.id.clone();
                line(format!("delegated-{}", session.id))
                    .text_color(p.t200)
                    .child(if session.state == RunState::Completed {
                        icon("circle-check", 15., p.done).into_any_element()
                    } else {
                        glyphs::session_state(session.state, 15., &p)
                    })
                    .child(ellipsis(session.title.clone()).flex_1())
                    .when(
                        matches!(session.state, RunState::NeedsInput | RunState::Failed),
                        |line| {
                            line.child(
                                div()
                                    .flex_none()
                                    .text_style(TextStyle::new(12.).weight(600.))
                                    .text_color(if session.state == RunState::Failed {
                                        p.destructive
                                    } else {
                                        p.fg
                                    })
                                    .child(session.state.label()),
                            )
                        },
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_session(id.clone(), window, cx)
                    }))
                    .into_any_element()
            })
            .collect::<Vec<_>>();
    let more = (!folded.is_empty()).then(|| {
        line(format!("{key}-more"))
            .pl(px(23.))
            .text_color(p.t300)
            .child(format!(
                "{} more · {}",
                folded.len(),
                shared_outcome(folded.iter().map(|s| s.state))
            ))
            .on_click(cx.listener(|this, _, _, cx| this.show_delegations(cx)))
    });
    div()
        .w_full()
        .px(px(GUTTER))
        .pb(px(10.))
        .flex()
        .flex_col()
        .child(
            div()
                .id(SharedString::from(key.to_owned()))
                .min_h(px(36.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .text_style(TextStyle::new(13.5))
                .text_color(p.t300)
                .active(|s| s.opacity(0.6))
                .child(mark(Relation::DelegatedTo, 15., cx))
                .child(delegated_heading(sessions.len()))
                .child(rotated_icon(
                    "chevron-right",
                    14.,
                    p.t300,
                    if open {
                        std::f32::consts::FRAC_PI_2
                    } else {
                        0.
                    },
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let key = toggled.clone();
                    this.toggle(
                        row,
                        move |memory| {
                            if !memory.delegations_closed.remove(&key) {
                                memory.delegations_closed.insert(key);
                            }
                        },
                        cx,
                    );
                })),
        )
        .when(open, |column| {
            column.child(
                div()
                    .ml(px(2.))
                    .pl(px(12.))
                    .border_l(px(1.5))
                    .border_color(p.border)
                    .flex()
                    .flex_col()
                    .children(rows)
                    .children(more),
            )
        })
        .into_any_element()
}

/// `After “<prompt>” · 1ee09e47 · 16:29`, as far as each is known, and the
/// commit's place in it.
pub fn branched_off(point: &BranchPoint) -> Option<(String, Option<std::ops::Range<usize>>)> {
    let prompt = point.turn_prompt.as_deref().and_then(|prompt| {
        first_non_empty_line(&PromptContent::parse(prompt).text)
            .map(|line| format!("After “{line}”"))
    });
    let commit = point
        .fork
        .as_ref()
        .and_then(|fork| fork.commit.as_deref())
        .map(|commit| commit.chars().take(8).collect::<String>());
    let facts: Vec<String> = prompt
        .into_iter()
        .chain(commit.clone())
        .chain(point.turn_ended.map(message_time))
        .collect();
    let line = facts.join(" · ");
    let code = commit.and_then(|commit| {
        let start = line.rfind(&commit)?;
        Some(start..start + commit.len())
    });
    (!line.is_empty()).then_some((line, code))
}

/// `text` with `code` in the monospaced face on its own ground.
fn with_code(
    text: String,
    code: Option<std::ops::Range<usize>>,
    color: Hsla,
    ground: Hsla,
) -> StyledText {
    let run = |len: usize, family: &'static str, ground| TextRun {
        len,
        font: gpui::font(family),
        color,
        background_color: ground,
        underline: None,
        strikethrough: None,
    };
    let code = code.unwrap_or(text.len()..text.len());
    let runs = [
        run(code.start, FAMILY, None),
        run(code.len(), MONO_FAMILY, Some(ground)),
        run(text.len() - code.end, FAMILY, None),
    ];
    StyledText::new(text).with_runs(runs.into_iter().filter(|run| run.len > 0).collect())
}

/// Where the session branched off its source; a tap goes to that turn there.
pub fn fork_point(point: &BranchPoint, title: &str, cx: &mut Context<SessionScreen>) -> AnyElement {
    let p = cx.palette().clone();
    let source = point.source_session_id.clone();
    let run = point.fork.as_ref().map(|fork| fork.run_id.clone());
    div()
        .w_full()
        .px(px(GUTTER))
        .pt(px(6.))
        .pb(px(14.))
        .child(
            div()
                .id("fork-point")
                .w_full()
                .px(px(12.))
                .py(px(10.))
                .rounded(px(14.))
                .bg(p.fork_fill)
                .active(|s| s.opacity(0.7))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .text_style(TextStyle::new(13.5).weight(600.).line_height(1.45))
                        .text_color(p.fork_text)
                        .child(mark(Relation::ContinuedFrom, 14., cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .line_clamp(2)
                                .text_ellipsis()
                                .child(format!("{} {title}", Relation::ContinuedFrom.label())),
                        )
                        .child(icon("chevron-right", 14., p.fork_text)),
                )
                .child(
                    div()
                        .text_style(TextStyle::new(12.5).line_height(1.45))
                        .text_color(p.t300)
                        .children(
                            branched_off(point).map(|(line, code)| {
                                with_code(line, code, p.t300, p.bg.opacity(0.7))
                            }),
                        )
                        .child(point.start()),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_session_at(source.clone(), run.clone(), window, cx)
                })),
        )
        .into_any_element()
}

/// Another session the conversation names where it came in: the one that
/// delegated the work, or one that continues from the turn above.
pub fn related_event(
    relation: Relation,
    id: &str,
    title: &str,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    let (text, fill) = match relation {
        Relation::ContinuedIn => (p.fork_text, p.fork_fill),
        _ => (p.primary, p.delegation_fill),
    };
    let target = id.to_owned();
    div()
        .w_full()
        .px(px(GUTTER))
        .pt(px(4.))
        .pb(px(12.))
        .flex()
        .justify_center()
        .child(
            div()
                .id(SharedString::from(format!("related-{id}")))
                .max_w_full()
                .h(px(30.))
                .pl(px(10.))
                .pr(px(12.))
                .rounded(px(15.))
                .bg(fill)
                .active(|s| s.opacity(0.7))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .text_style(TextStyle::new(12.5))
                .text_color(text)
                .child(mark(relation, 13., cx))
                .child(ellipsis(format!("{} {title}", relation.label())))
                .child(icon("chevron-right", 13., text))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_session(target.clone(), window, cx)
                })),
        )
        .into_any_element()
}

/// A relation's mark in its colour.
pub fn mark(relation: Relation, size: f32, cx: &gpui::App) -> impl IntoElement {
    icon(
        glyphs::relation_mark(relation),
        size,
        glyphs::relation_color(relation, cx.palette()),
    )
}

/// One line, cut with an ellipsis.
pub fn ellipsis(text: String) -> gpui::Div {
    div()
        .min_w_0()
        .whitespace_nowrap()
        .overflow_hidden()
        .text_ellipsis()
        .child(text)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::screens::sessions::layout::tests::{at, session};
    use crate::services::conversation::ReferencedSession;

    pub fn relative(id: &str, relation: Relation, state: RunState, since: i64) -> Relative {
        Relative {
            id: id.into(),
            title: id.into(),
            relation,
            state,
            agent: None,
            updated_at: at(-since),
            turn_started: None,
            since: at(-since),
            fork: None,
        }
    }

    fn reference(id: &str, relation: Relation, status: &str) -> Reference {
        Reference::Session {
            session: ReferencedSession {
                id: id.into(),
                title: format!("read {id}"),
                is_running: false,
                awaiting_input: false,
                status: status.into(),
                agent: Some("CODEX".into()),
                updated_at: at(9),
                turn_started: None,
            },
            relation,
            since: at(20),
            fork: None,
        }
    }

    fn delegated(id: &str, from: &str) -> SessionSummary {
        let mut session = session(id, "p", id, 5);
        session.delegated_from_id = Some(from.into());
        session
    }

    #[test]
    fn the_session_list_corrects_what_the_references_were_read_with() {
        use Relation::*;
        let references = [
            reference("used", Uses, "completed"),
            reference("done", DelegatedTo, "completed"),
            reference("asks", DelegatedTo, "in_progress"),
            reference("moved", DelegatedTo, "completed"),
            reference("copy", ContinuedIn, "completed"),
            Reference::Path {
                path: "a.md".into(),
                is_directory: false,
                relation: Uses,
            },
        ];
        let mut asks = delegated("asks", "me");
        asks.awaiting_input = true;
        let mut new = delegated("new", "me");
        new.is_running = true;
        let held = [asks, new, delegated("moved", "other")];
        let rows = relatives("me", &references, held.iter());
        let seen: Vec<_> = rows
            .iter()
            .map(|r| (r.id.as_str(), r.relation, r.state))
            .collect();
        assert_eq!(
            seen,
            [
                ("asks", DelegatedTo, RunState::NeedsInput),
                ("new", DelegatedTo, RunState::Running),
                ("done", DelegatedTo, RunState::Completed),
                ("copy", ContinuedIn, RunState::Completed),
                ("used", Uses, RunState::Completed),
            ]
        );
        assert_eq!(rows[0].title, "asks", "the live title");
        assert_eq!(rows[0].since, at(20), "when it was delegated");
        assert_eq!(
            DelegationCounts::of(&rows),
            DelegationCounts {
                waiting: 1,
                working: 1,
                total: 3
            }
        );
    }

    #[test]
    fn a_turn_delegated_the_sessions_that_came_about_while_it_ran() {
        let done = RunState::Completed;
        let rows = [
            relative("before", Relation::DelegatedTo, done, 1),
            relative("during", Relation::DelegatedTo, done, 5),
            relative("fork", Relation::ContinuedIn, done, 5),
            relative("after", Relation::DelegatedTo, done, 11),
        ];
        let ids = |completed| -> Vec<String> {
            let run = RunTime {
                started: at(-2),
                completed,
            };
            delegated_during(&rows, &run)
                .into_iter()
                .map(|r| r.id)
                .collect()
        };
        assert_eq!(ids(Some(at(-10))), ["during"]);
        assert_eq!(ids(None), ["during", "after"], "still at work");
    }

    #[test]
    fn the_branch_point_names_what_is_known_of_it() {
        let mut point = BranchPoint {
            source_session_id: "s".into(),
            source_title: None,
            fork: Some(ForkPoint {
                run_id: "r".into(),
                commit: Some("1ee09e47d0a1".into()),
            }),
            turn_prompt: Some("\nVerify the viewer\nand more".into()),
            turn_ended: None,
            copied: false,
        };
        assert_eq!(
            branched_off(&point).unwrap(),
            ("After “Verify the viewer” · 1ee09e47".into(), Some(33..41))
        );
        assert_eq!(point.start(), "Started from a summary");
        point.fork = None;
        point.turn_prompt = None;
        assert_eq!(branched_off(&point), None);
        point.copied = true;
        assert_eq!(point.start(), "Started from a copy of the conversation");
        assert_eq!(delegated_heading(1), "Delegated 1 session");
        assert_eq!(delegated_heading(4), "Delegated 4 sessions");
    }
}
