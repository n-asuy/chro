//! The delegated sessions by how they stand: those that wait on the user,
//! those at work, and the finished ones, folded.
use super::super::layout::working_time;
use super::super::relations::{ellipsis, with, Relative};
use super::super::SessionScreen;
use super::references::agent_detail;
use super::{open_related, titled_header};
use crate::screens::sessions::layout::{recent_time, shared_outcome, RunState};
use crate::services::conversation::{time_left, ConversationService, Relation};
use crate::shell::Sheets;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::{glyphs, icon};
use chrono::{DateTime, Utc};
use gpui::{
    div, prelude::*, px, AnyElement, AnyView, App, Context, Entity, IntoElement, SharedString,
    Task, Window,
};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

pub struct DelegationsSheet {
    screen: Entity<SessionScreen>,
    sheets: Entity<Sheets>,
    service: ConversationService,
    /// When each waiting session's question times out.
    timeouts: HashMap<String, DateTime<Utc>>,
    /// The waiting sessions the timeouts were read for.
    asked: HashSet<String>,
    shows_finished: bool,
    _read: Option<Task<()>>,
    /// Working times move on.
    _ticker: Task<()>,
}

impl SessionScreen {
    /// Opens the delegated sessions on what the desktop has now.
    pub(in super::super) fn show_delegations(&mut self, cx: &mut Context<Self>) {
        if let Some(feed) = &self.feed {
            feed.reload_references();
        }
        let sheets = self.shell.sheets.clone();
        let service = self.service.clone();
        let screen = cx.entity();
        let view: AnyView = cx
            .new(|cx| DelegationsSheet::new(screen, sheets.clone(), service, cx))
            .into();
        sheets.update(cx, |sheets, cx| sheets.present_grouped(view, cx));
    }
}

/// The delegated sessions in the sheet's groups, each in its order.
#[derive(Debug, Default, PartialEq)]
struct Groups {
    waiting: Vec<Relative>,
    working: Vec<Relative>,
    /// Finished ones, and those that never started.
    rest: Vec<Relative>,
}

impl Groups {
    fn of(relatives: &[Relative]) -> Self {
        let mut groups = Self::default();
        for session in with(relatives, Relation::DelegatedTo) {
            match session.state {
                RunState::NeedsInput => &mut groups.waiting,
                RunState::Running => &mut groups.working,
                _ => &mut groups.rest,
            }
            .push(session.clone());
        }
        groups
    }

    fn total(&self) -> usize {
        self.waiting.len() + self.working.len() + self.rest.len()
    }
}

impl DelegationsSheet {
    fn new(
        screen: Entity<SessionScreen>,
        sheets: Entity<Sheets>,
        service: ConversationService,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&screen, |_, _, cx| cx.notify()).detach();
        Self {
            screen,
            sheets,
            service,
            timeouts: HashMap::new(),
            asked: HashSet::new(),
            shows_finished: false,
            _read: None,
            _ticker: cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }),
        }
    }

    fn read_timeouts(&mut self, waiting: &[Relative], cx: &mut Context<Self>) {
        let ids: HashSet<String> = waiting.iter().map(|s| s.id.clone()).collect();
        if ids == self.asked {
            return;
        }
        self.asked = ids;
        let call = self.service.waiting_approvals();
        self._read = Some(cx.spawn(async move |this, cx| {
            let Ok(approvals) = call.await else {
                return;
            };
            this.update(cx, |this, cx| {
                this.timeouts = approvals
                    .into_iter()
                    .filter_map(|(session, waiting)| Some((session, waiting.timeout_at?)))
                    .collect();
                cx.notify();
            })
            .ok();
        }));
    }

    fn standing(&self, session: &Relative, now: DateTime<Utc>) -> String {
        match session.state {
            RunState::NeedsInput => self.timeouts.get(&session.id).map(|at| time_left(*at, now)),
            RunState::Running => session.turn_started.map(|at| working_time(now - at)),
            state => Some(format!(
                "{} · {}",
                state.label(),
                recent_time(session.updated_at, now)
            )),
        }
        .unwrap_or_else(|| session.state.label().to_owned())
    }

    fn table(&self, sessions: &[Relative], cx: &App) -> AnyElement {
        let p = cx.palette().clone();
        let now = Utc::now();
        div()
            .mx(px(16.))
            .rounded(px(14.))
            .bg(p.bg)
            .overflow_hidden()
            .flex()
            .flex_col()
            .children(sessions.iter().enumerate().map(|(n, session)| {
                div()
                    .id(SharedString::from(format!("delegation-{}", session.id)))
                    .relative()
                    .min_h(px(56.))
                    .px(px(14.))
                    .py(px(8.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .active(|s| s.bg(p.pressed))
                    .when(n > 0, |row| {
                        row.child(
                            div()
                                .absolute()
                                .top_0()
                                .left(px(42.))
                                .right_0()
                                .h(px(0.5))
                                .bg(p.border),
                        )
                    })
                    .child(glyphs::session_state(session.state, 16., &p))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                ellipsis(session.title.clone())
                                    .text_style(TextStyle::new(14.5).weight(500.).line_height(1.3))
                                    .text_color(p.fg),
                            )
                            .child(
                                ellipsis(agent_detail(session, &self.standing(session, now)))
                                    .text_style(
                                        TextStyle::new(12.)
                                            .weight(if session.state == RunState::NeedsInput {
                                                600.
                                            } else {
                                                400.
                                            })
                                            .line_height(1.3),
                                    )
                                    .text_color(p.t300),
                            ),
                    )
                    .child(icon("chevron-right", 15., p.t400))
                    .on_click(open_related(
                        session.id.clone(),
                        self.screen.downgrade(),
                        self.sheets.clone(),
                    ))
            }))
            .into_any_element()
    }
}

fn heading(title: &str, count: usize, cx: &App) -> gpui::Div {
    div()
        .min_h(px(36.))
        .px(px(32.))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .text_style(TextStyle::new(13.).weight(600.))
        .text_color(cx.palette().t300)
        .child(format!("{title} · {count}"))
}

impl Render for DelegationsSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let screen = self.screen.read(cx);
        let groups = Groups::of(&screen.relatives);
        let title = screen.session_title(cx);
        self.read_timeouts(&groups.waiting, cx);
        let group = |title: &str, sessions: &[Relative]| {
            (!sessions.is_empty()).then(|| {
                div()
                    .pb(px(10.))
                    .child(heading(title, sessions.len(), cx))
                    .child(self.table(sessions, cx))
            })
        };
        let waiting = group(RunState::NeedsInput.label(), &groups.waiting);
        let working = group(RunState::Running.label(), &groups.working);
        let outcome = shared_outcome(groups.rest.iter().map(|s| s.state));
        let open = self.shows_finished;
        let rest = (!groups.rest.is_empty()).then(|| {
            div()
                .child(
                    heading(outcome, groups.rest.len(), cx)
                        .id("finished-delegations")
                        .min_h(px(44.))
                        .active(|s| s.opacity(0.6))
                        .child(icon(
                            if open {
                                "chevron-down"
                            } else {
                                "chevron-right"
                            },
                            14.,
                            p.t300,
                        ))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.shows_finished = !this.shows_finished;
                            cx.notify();
                        })),
                )
                .when(open, |group| group.child(self.table(&groups.rest, cx)))
        });
        div()
            .flex()
            .flex_col()
            .child(titled_header(
                "Delegated sessions",
                format!("{title} · {}", groups.total()),
                &self.sheets,
                cx,
            ))
            .child(
                div()
                    .id("delegations")
                    .max_h(window.viewport_size().height * 0.7)
                    .overflow_y_scroll()
                    .pb(px(8.))
                    .flex()
                    .flex_col()
                    .children(waiting)
                    .children(working)
                    .children(rest),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::session::relations::tests::relative;

    #[test]
    fn delegated_sessions_stand_in_three_groups_and_only_they() {
        use RunState::*;
        let to = Relation::DelegatedTo;
        let groups = Groups::of(&[
            relative("asks", to, NeedsInput, 1),
            relative("works", to, Running, 1),
            relative("new", to, Pending, 1),
            relative("done", to, Completed, 1),
            relative("gone", to, Cancelled, 1),
            relative("copy", Relation::ContinuedIn, Running, 1),
        ]);
        let ids = |sessions: &[Relative]| -> Vec<String> {
            sessions.iter().map(|s| s.id.clone()).collect()
        };
        assert_eq!(ids(&groups.waiting), ["asks"]);
        assert_eq!(ids(&groups.working), ["works"]);
        assert_eq!(ids(&groups.rest), ["new", "done", "gone"]);
        assert_eq!(groups.total(), 5);
    }
}
