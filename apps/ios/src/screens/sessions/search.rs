//! Matching and result rows shared by Search and the local Sessions filter.
use super::layout::{relative_time, RunState, StatusMarker};
use super::store::Workspace;
use crate::services::sessions::SessionSummary;
use crate::theme::{Palette, TextStyle, TextStyled, ThemeExt};
use crate::ui::{glyphs, icon, search_field::search_field, text_input::TextInput};
use chrono::{DateTime, Utc};
use gpui::{
    div, prelude::*, px, App, Div, Entity, FontWeight, HighlightStyle, Stateful, StyledText, Window,
};
use regex::Regex;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Scope {
    #[default]
    All,
    Sessions,
    Needs,
    Files,
}

impl Scope {
    pub fn files(self) -> bool {
        matches!(self, Self::All | Self::Files)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Attention {
    Waiting,
    Failed,
    None,
}

pub(super) struct Hit<'a> {
    pub session: &'a SessionSummary,
    pub project: String,
    pub attention: Attention,
    viewed: Option<DateTime<Utc>>,
    rank: u8,
}

pub(super) fn ranked<'a>(
    sessions: impl Iterator<Item = &'a SessionSummary>,
    project_name: impl Fn(&str) -> String,
    viewed_at: &HashMap<String, DateTime<Utc>>,
    needle: Option<&Regex>,
    scope: Scope,
    project_id: Option<&str>,
) -> Vec<Hit<'a>> {
    if scope == Scope::Files {
        return Vec::new();
    }
    // Held rows precede server results, so a live update wins over an older reply.
    let mut seen = HashSet::new();
    let mut hits = Vec::new();
    for session in sessions {
        if !seen.insert(&session.id) || project_id.is_some_and(|id| session.project_id != id) {
            continue;
        }
        let viewed = viewed_at.get(&session.id).copied();
        let attention = if RunState::of(session) == RunState::NeedsInput {
            Attention::Waiting
        } else if StatusMarker::derive(session, viewed, false) == Some(StatusMarker::FailedUnread) {
            Attention::Failed
        } else {
            Attention::None
        };
        if scope == Scope::Needs && attention == Attention::None {
            continue;
        }
        let project = project_name(&session.project_id);
        let rank = if let Some(pattern) = needle {
            let Some(rank) = session.search_rank(pattern, &project) else {
                continue;
            };
            rank
        } else {
            0
        };
        hits.push(Hit {
            session,
            project,
            attention,
            viewed,
            rank,
        });
    }
    hits.sort_by_key(|h| (h.rank, h.attention, Reverse(h.session.updated_at)));
    hits
}

pub(super) fn recent<'a>(hits: &'a [Hit<'a>], scope: Scope) -> Vec<&'a Hit<'a>> {
    let mut opened: Vec<_> = hits
        .iter()
        .filter(|h| {
            h.viewed.is_some() && (scope == Scope::Sessions || h.attention == Attention::None)
        })
        .collect();
    opened.sort_by_key(|h| Reverse(h.viewed));
    opened.truncate(if scope == Scope::Sessions { 10 } else { 5 });
    opened
}

/// The offsets from both regex and FilesService are UTF-8 byte offsets.
pub(super) fn highlighted(
    text: &str,
    ranges: impl IntoIterator<Item = Range<usize>>,
    p: &Palette,
) -> StyledText {
    let mut tint = p.primary;
    tint.a = 0.25;
    let style = HighlightStyle {
        background_color: Some(tint),
        font_weight: Some(FontWeight(650.)),
        ..Default::default()
    };
    StyledText::new(text.to_owned())
        .with_highlights(ranges.into_iter().map(|r| (r, style)).collect::<Vec<_>>())
}

pub(super) fn marked(text: &str, needle: Option<&Regex>, p: &Palette) -> StyledText {
    highlighted(
        text,
        needle
            .into_iter()
            .flat_map(|re| re.find_iter(text).map(|m| m.range())),
        p,
    )
}

fn excerpt(text: &str, start: usize, before: usize) -> String {
    let offset = text[..start]
        .char_indices()
        .rev()
        .nth(before)
        .map_or(0, |(i, c)| i + c.len_utf8());
    let tail = &text[offset..];
    let end = tail.char_indices().nth(140).map_or(tail.len(), |(i, _)| i);
    let mut result = tail[..end].replace(['\n', '\r', '\t'], " ");
    if offset > 0 {
        result.insert(0, '…');
    }
    if end < tail.len() {
        result.push('…');
    }
    result
}

fn detail(
    session: &SessionSummary,
    needle: Option<&Regex>,
    compact: bool,
) -> Option<(&'static str, String)> {
    let summary = session.summary.as_deref().filter(|s| !s.is_empty());
    if let Some(re) = needle {
        for (label, text) in [("Summary", summary), ("Note", session.note.as_deref())] {
            if let Some(text) = text {
                if let Some(hit) = re.find(text) {
                    return Some((
                        label,
                        excerpt(text, hit.start(), if compact { 6 } else { 16 }),
                    ));
                }
            }
        }
        if compact {
            if let Some(branch) = session.branch.as_deref() {
                if let Some(hit) = re.find(branch) {
                    return Some(("", excerpt(branch, hit.start(), 6)));
                }
            }
        }
    }
    summary.map(|s| ("", excerpt(s, 0, 0)))
}

pub(super) fn line() -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

pub(super) fn action(
    id: &'static str,
    glyph: &'static str,
    title: String,
    cx: &App,
) -> Stateful<Div> {
    let p = cx.palette();
    div()
        .id(id)
        .flex()
        .items_center()
        .h(px(44.))
        .px(px(10.))
        .gap(px(8.))
        .text_style(TextStyle::new(15.).weight(500.))
        .text_color(p.primary)
        .active(|s| s.bg(p.pressed))
        .child(icon(glyph, 16., p.primary))
        .child(line().child(title))
}

pub(super) fn field(input: &Entity<TextInput>, compact: bool, window: &Window, cx: &App) -> Div {
    let p = cx.palette();
    let filled = !input.read(cx).content().is_empty();
    let clear = filled.then(|| {
        let input = input.clone();
        div()
            .id("clear-search")
            .size(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .size(px(17.))
                    .rounded_full()
                    .bg(p.t400)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("x", 13., p.bg)),
            )
            .on_click(move |_, _, cx| input.update(cx, |i, cx| i.set_content("", cx)))
            .into_any_element()
    });
    let cancel = input.clone();
    div()
        .flex()
        .items_center()
        .flex_none()
        .px(px(12.))
        .pt(px(2.))
        .pb(px(if compact { 6. } else { 8. }))
        .gap(px(10.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(search_field(input, 15., clear, window, cx)),
        )
        .when(
            filled || input.read(cx).focus_handle().is_focused(window),
            |row| {
                row.child(
                    div()
                        .id("cancel-search")
                        .flex_none()
                        .h(px(44.))
                        .flex()
                        .items_center()
                        .text_style(TextStyle::new(16.).weight(500.))
                        .text_color(p.primary)
                        .child("Cancel")
                        .on_click(move |_, window, cx| {
                            cancel.update(cx, |i, cx| i.set_content("", cx));
                            window.blur(cx);
                        }),
                )
            },
        )
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Row {
    Compact,
    Result,
    Recent,
    State,
}

pub(super) fn session_row(
    hit: &Hit,
    kind: Row,
    needle: Option<&Regex>,
    workspace: &Workspace,
    cx: &App,
) -> Stateful<Div> {
    let p = cx.palette();
    let session = hit.session;
    let compact = kind == Row::Compact;
    let marker = workspace.leading_marker(session, compact);
    let title = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(
            line()
                .flex_1()
                .text_style(TextStyle::new(if compact { 15.5 } else { 15. }).weight(500.))
                .text_color(p.fg)
                .child(marked(session.display_title(), needle, p)),
        )
        .child(if session.is_running {
            glyphs::activity(session.awaiting_input, 15., p)
        } else {
            div()
                .flex_none()
                .text_style(TextStyle::new(12.5))
                .text_color(p.t300)
                .child(relative_time(session.updated_at, Utc::now()))
                .into_any_element()
        });
    let mut body = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(3.))
        .child(title);
    let meta = div()
        .flex()
        .items_center()
        .gap(px(4.))
        .text_style(TextStyle::new(if compact { 13. } else { 12.5 }))
        .text_color(p.t300)
        .child(
            line()
                .max_w(gpui::relative(0.5))
                .child(marked(&hit.project, needle, p)),
        );
    let dot = || div().flex_none().child("·");
    if compact {
        body = body.child(
            meta.when_some(detail(session, needle, true), |m, (_, text)| {
                m.child(dot())
                    .child(line().flex_1().child(marked(&text, needle, p)))
            }),
        );
    } else {
        let meta = if kind == Row::State {
            let (state, color) = if hit.attention == Attention::Waiting {
                ("Waiting for approval", p.amber)
            } else {
                ("Failed", p.destructive)
            };
            meta.child(dot())
                .child(line().text_color(color).child(state))
        } else {
            meta.when_some(
                session.branch.as_deref().filter(|s| !s.is_empty()),
                |m, branch| {
                    let start = needle.and_then(|r| r.find(branch)).map_or(0, |m| m.start());
                    m.child(dot()).child(
                        line()
                            .flex_1()
                            .text_style(TextStyle::new(12.).mono())
                            .child(marked(&excerpt(branch, start, 8), needle, p)),
                    )
                },
            )
        };
        body = body.child(meta);
        if kind == Row::Result {
            if let Some((label, text)) = detail(session, needle, false) {
                body = body.child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .when(!label.is_empty(), |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .text_style(TextStyle::new(12.5).weight(500.))
                                    .text_color(p.t300)
                                    .child(label),
                            )
                        })
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .text_style(TextStyle::new(13.))
                                .text_color(p.t200)
                                .line_clamp(2)
                                .overflow_hidden()
                                .child(marked(&text, needle, p)),
                        ),
                );
            }
        }
    }
    div()
        .id(gpui::SharedString::from(format!("match-{}", session.id)))
        .flex()
        .p(px(10.))
        .gap(px(10.))
        .rounded(px(6.))
        .active(|s| s.bg(p.pressed))
        .child(
            div()
                .w(px(18.))
                .flex_none()
                .flex()
                .justify_center()
                .child(glyphs::leading_marker(&marker, 16., p, p.bg)),
        )
        .child(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::sessions::layout::tests::session;
    use crate::services::sessions::search_pattern;

    #[test]
    fn rank_by_field_then_waiting_unread_failure_and_recency() {
        let mut sessions = [
            session("project", "p", "Login", 0),
            session("branch", "p", "Login", 1),
            session("summary", "p", "Login", 2),
            session("note", "p", "Login", 3),
            session("substring", "p", "Fix Auth", 4),
            session("prefix", "p", "AUTH", 5),
            session("wait", "p", "Auth?", 7),
            session("failed", "p", "Auth!", 6),
        ];
        sessions[1].branch = Some("fix/auth".into());
        sessions[2].summary = Some("日本語 auth".into());
        sessions[3].note = Some("Auth memo".into());
        sessions[6].awaiting_input = true;
        sessions[7].status = "failed".into();
        let re = search_pattern(" auth ").unwrap();
        let hits = ranked(
            sessions.iter().chain(sessions.iter()),
            |_| "Auth service".into(),
            &HashMap::new(),
            Some(&re),
            Scope::All,
            None,
        );
        assert_eq!(
            hits.iter()
                .map(|h| h.session.id.as_str())
                .collect::<Vec<_>>(),
            [
                "wait",
                "failed",
                "prefix",
                "substring",
                "summary",
                "note",
                "branch",
                "project"
            ]
        );
    }

    #[test]
    fn switching_scope_and_project_respects_read_failures_and_open_order() {
        let mut sessions = [
            session("old", "a", "Login", 1),
            session("new", "b", "Login", 0),
            session("waiting", "a", "Login", 2),
        ];
        sessions[1].status = "failed".into();
        sessions[2].awaiting_input = true;
        let viewed = HashMap::from([
            ("old".into(), sessions[0].updated_at),
            ("new".into(), sessions[1].updated_at),
        ]);
        let scoped = |scope, project| {
            ranked(
                sessions.iter(),
                |_| String::new(),
                &viewed,
                None,
                scope,
                project,
            )
        };
        let all = scoped(Scope::All, None);
        assert_eq!(recent(&all, Scope::All)[0].session.id, "new");
        assert_eq!(scoped(Scope::Sessions, Some("a")).len(), 2);
        assert_eq!(scoped(Scope::Needs, None).len(), 1);
        assert!(scoped(Scope::Needs, Some("b")).is_empty());
        assert!(scoped(Scope::Files, None).is_empty());
        assert!(Scope::Files.files() && Scope::All.files());
        assert!(!Scope::Sessions.files() && !Scope::Needs.files());
    }

    #[test]
    fn excerpts_and_highlights_keep_original_byte_boundaries() {
        let mut s = session("a", "p", "Title", 0);
        s.summary = Some("unrelated".into());
        s.note = Some(format!("前{}İ🦀AuTh認証auth", "い".repeat(20)));
        let needle = search_pattern("auth").unwrap();
        let (label, text) = detail(&s, Some(&needle), false).unwrap();
        assert_eq!(label, "Note");
        assert_eq!(text, format!("…{}İ🦀AuTh認証auth", "い".repeat(14)));
        let ranges: Vec<_> = needle.find_iter(&text).map(|m| m.range()).collect();
        assert_eq!(ranges, [51..55, 61..65]);
        assert_eq!(&text[ranges[0].clone()], "AuTh");
        assert!(search_pattern("  ").is_none());
    }
}
