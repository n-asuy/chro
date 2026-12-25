//! The Sessions destination: every session by day, the sessions a session
//! delegated nested under it with lines, finished delegations folded.
use crate::m3::{self, Scheme, SchemeExt};
use crate::navigation::{Navigation, Tab};
use crate::phone::Phone;
use gpui::{div, prelude::*, px, relative, AnyElement, Context, IntoElement};
use ios::screens::sessions::layout::{
    recent_time, DelegationTail, RunState, SessionListRow, Subline,
};
use ios::services::conversation::Relation;
use ios::services::sessions::SessionSummary;
use ios::theme::ThemeExt;
use ios::ui::agent_logo::agent_logo_by_name;
use ios::ui::glyphs::{relation_color, relation_mark};

/// Left edge of the line that joins a delegated session to its delegator.
const JOIN_X: f32 = 35.;
/// How far each nesting level moves right.
const INDENT: f32 = 32.;

impl Phone {
    pub(crate) fn sessions_screen(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = cx.scheme().clone();
        let groups =
            self.store
                .session_groups(&self.nav.collapsed, &self.nav.unfolded, Phone::now());
        let scroll = self.list_scroll("sessions");
        let mut list = div()
            .id("sessions-list")
            .track_scroll(&scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb(px(96.));
        for group in groups {
            if let Some(title) = group.title {
                list = list.child(m3::list_heading(title, s.primary));
            }
            for (n, row) in group.rows.iter().enumerate() {
                let next_depth = group.rows.get(n + 1).map_or(0, |next| next.depth);
                let last = next_depth < row.depth;
                list = list.child(self.session_row(row, last, cx));
                for tail in &row.tails {
                    list = list.child(self.tail_row(tail, cx));
                }
            }
        }
        let bar = m3::AppBar {
            navigation: None,
            title: "Sessions".into(),
            subtitle: None,
            actions: vec![
                m3::icon_button(
                    "sessions-search",
                    m3::icon("search", 24., s.on_surface_variant),
                )
                .on_click(cx.listener(|this, _, _, cx| this.select(Tab::Search, cx)))
                .into_any_element(),
                m3::icon_button(
                    "sessions-filter",
                    m3::icon("sliders-horizontal", 22., s.on_surface_variant),
                )
                .into_any_element(),
                m3::icon_button("sessions-more", m3::more_dots(s.on_surface_variant))
                    .into_any_element(),
            ],
        }
        .render(&s);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(bar)
            .child(list)
            .into_any_element()
    }

    fn session_row(&self, row: &SessionListRow, last: bool, cx: &mut Context<Self>) -> AnyElement {
        let s = cx.scheme().clone();
        let session = &row.session;
        let nested = row.depth > 0;
        let state = RunState::of(session);
        let unread = self.store.is_unread(session);
        let delegator = session
            .delegated_from_id
            .as_deref()
            .and_then(|id| self.store.session(id))
            .map(|d| d.display_title().to_owned());
        let subline = Subline::derive(
            session,
            delegator.as_deref(),
            self.store.project_name(&session.project_id),
            nested,
            false,
        );
        let (avatar, logo, title_size, sub_size) = if nested {
            (28., 15., 15., 13.)
        } else {
            (40., 20., 16., 14.)
        };
        let emphasis = state == RunState::Running || unread;
        let sub = subline_element(subline, row.descendant_count, sub_size, &s, cx);
        let trailing = self.trailing(row, state, unread, cx);
        let indent = INDENT * row.depth.saturating_sub(1) as f32;
        let id = session.id.clone();
        div()
            .id(gpui::ElementId::Name(
                format!("session-{}", session.id).into(),
            ))
            .relative()
            .flex()
            .items_center()
            .gap(px(12.))
            .py(px(10.))
            .pr(px(16.))
            .pl(px(if nested { 72. + indent } else { 16. }))
            .min_h(px(if nested { 56. } else { 72. }))
            .active(|r| r.bg(gpui::hsla(0., 0., 0., 0.06)))
            .when(nested, |r| {
                r.children(join_lines(JOIN_X + indent, last, &s))
            })
            .child(m3::avatar(agent_mark(session, logo, &s), avatar, &s))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .line_height(relative(1.35))
                    .child(m3::text(
                        m3::line(session.display_title().to_owned()),
                        title_size,
                        if emphasis { 600. } else { 400. },
                    ))
                    .children(sub),
            )
            .child(trailing)
            .on_click(cx.listener(move |this, _, _, cx| this.open(&id, cx)))
            .into_any_element()
    }

    /// The time, or how the run stands, and the fold of a delegator.
    fn trailing(
        &self,
        row: &SessionListRow,
        state: RunState,
        unread: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = cx.scheme().clone();
        let session = &row.session;
        let column = m3::text(div(), 12., 400.)
            .flex_none()
            .flex()
            .flex_col()
            .items_end()
            .gap(px(6.))
            .text_color(s.on_surface_variant);
        if row.depth > 0 {
            return column
                .child(state_mark(&session.id, state, &s))
                .into_any_element();
        }
        let column = match state {
            RunState::Running => column.child(m3::loading_indicator(
                gpui::ElementId::Name(format!("working-{}", session.id).into()),
                16.,
                s.primary,
            )),
            _ => column
                .child(recent_time(session.updated_at, Phone::now()))
                .when(state == RunState::NeedsInput, |c| c.child(dot(s.amber)))
                .when(unread, |c| c.child(dot(s.primary))),
        };
        if row.descendant_count == 0 {
            return column.into_any_element();
        }
        let parent = session.id.clone();
        column
            .child(
                div()
                    .id(gpui::ElementId::Name(format!("fold-{}", session.id).into()))
                    .child(m3::icon(
                        if row.expanded {
                            "chevron-up"
                        } else {
                            "chevron-down"
                        },
                        18.,
                        s.on_surface_variant,
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        Navigation::toggle(&mut this.nav.collapsed, &parent);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn tail_row(&self, tail: &DelegationTail, cx: &mut Context<Self>) -> AnyElement {
        let s = cx.scheme().clone();
        let label = match tail.folded {
            Some((count, _)) => format!("{count} more delegated"),
            None => "Show fewer".to_owned(),
        };
        let parent = tail.parent_id.clone();
        m3::text(div(), 14., 500.)
            .id(gpui::ElementId::Name(
                format!("tail-{}", tail.parent_id).into(),
            ))
            .pt(px(8.))
            .pb(px(10.))
            .pr(px(16.))
            .pl(px(72. + INDENT * tail.depth.saturating_sub(1) as f32))
            .text_color(s.primary)
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                Navigation::toggle(&mut this.nav.unfolded, &parent);
                cx.notify();
            }))
            .into_any_element()
    }
}

/// The agent's mark, or the session's initial before any turn ran.
pub(crate) fn agent_mark(session: &SessionSummary, size: f32, s: &Scheme) -> AnyElement {
    agent_logo_by_name(session.last_executor.as_deref(), size, s.on_surface)
        .unwrap_or_else(|| m3::icon("message-square", size, s.on_surface_variant))
}

/// An 8 dp dot: unread in the primary colour, waiting in amber.
pub(crate) fn dot(color: gpui::Hsla) -> AnyElement {
    div()
        .size(px(8.))
        .flex_none()
        .rounded_full()
        .bg(color)
        .into_any_element()
}

/// How a delegated session stands: waiting, at work, done or not.
pub(crate) fn state_mark(id: &str, state: RunState, s: &Scheme) -> AnyElement {
    match state {
        RunState::NeedsInput => dot(s.amber),
        RunState::Running => m3::loading_indicator(
            gpui::ElementId::Name(format!("state-{id}").into()),
            16.,
            s.primary,
        ),
        RunState::Completed => m3::icon("check", 18., s.done),
        RunState::Failed => m3::icon("circle-alert", 18., s.error),
        RunState::Pending => m3::icon("circle", 18., s.outline),
        RunState::Cancelled => m3::icon("circle-slash", 18., s.outline),
    }
}

/// The line to the delegator: an elbow into this row and, unless it is the
/// last, the line on to the next sibling.
fn join_lines(x: f32, last: bool, s: &Scheme) -> Vec<AnyElement> {
    let elbow = div()
        .absolute()
        .left(px(x))
        .top(px(-2.))
        .bottom(relative(0.5))
        .w(px(14.))
        .border_l_2()
        .border_b_2()
        .rounded_bl(px(8.))
        .border_color(s.outline_variant)
        .into_any_element();
    let mut lines = vec![elbow];
    if !last {
        lines.push(
            div()
                .absolute()
                .left(px(x))
                .top(relative(0.5))
                .bottom(px(-2.))
                .w(px(2.))
                .bg(s.outline_variant)
                .into_any_element(),
        );
    }
    lines
}

/// The row's second line: the relation in its mark and colour, or the
/// project; then how many sessions it delegated.
fn subline_element(
    subline: Option<Subline>,
    delegated: usize,
    size: f32,
    s: &Scheme,
    cx: &Context<Phone>,
) -> Option<AnyElement> {
    if subline.is_none() && delegated == 0 {
        return None;
    }
    let p = cx.palette();
    let fact = subline.map(|subline| {
        let relation = subline.relation();
        div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(4.))
            .when_some(relation, |fact, relation| {
                fact.text_color(relation_color(relation, p)).child(m3::icon(
                    relation_mark(relation),
                    13.,
                    relation_color(relation, p),
                ))
            })
            .child(m3::line(subline.text()))
    });
    let delegated = (delegated > 0).then(|| {
        let color = relation_color(Relation::DelegatedTo, p);
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(3.))
            .text_color(color)
            .child(m3::icon(relation_mark(Relation::DelegatedTo), 12., color))
            .child(format!("{delegated} delegated"))
    });
    let has_both = fact.is_some() && delegated.is_some();
    Some(
        m3::text(div(), size, 400.)
            .min_w_0()
            .flex()
            .items_center()
            .text_color(s.on_surface_variant)
            .children(fact)
            .when(has_both, |l| {
                l.child(div().flex_none().px(px(4.)).child("·"))
            })
            .children(delegated)
            .into_any_element(),
    )
}
