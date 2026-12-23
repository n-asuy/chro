//! The References sheet: the session and the sessions it came from, was
//! continued in or delegated to on one line, then what it only refers to.
use super::super::relations::{ellipsis, with, Relative};
use super::super::SessionScreen;
use super::{open_related, sessions_label, titled_header};
use crate::screens::sessions::layout::{fold_finished, recent_time, shared_outcome, RunState};
use crate::services::composer::AgentKind;
use crate::services::conversation::{Reference, ReferencesState, Relation};
use crate::shell::Sheets;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::{glyphs, icon, text};
use chrono::Utc;
use gpui::{
    div, prelude::*, px, relative, AnyElement, AnyView, App, Context, Entity, Hsla, IntoElement,
    SharedString, Window,
};

/// Where a node's text begins, and the middle of the line left of it.
const TEXT_LEFT: f32 = 52.;
const LINE_X: f32 = 32.;
/// Sessions that refer to this one, listed until there are more than these.
const REFERENCED_BY_SHOWN: usize = 3;

pub struct ReferencesSheet {
    screen: Entity<SessionScreen>,
    sheets: Entity<Sheets>,
    /// The paths resolution was asked for.
    asked: Vec<String>,
    /// Every finished delegated session shows.
    all_delegated: bool,
    /// Every session that refers to this one shows.
    all_referencing: bool,
}

impl SessionScreen {
    /// Opens the References sheet on what the desktop has now.
    pub(in super::super) fn show_references(&mut self, cx: &mut Context<Self>) {
        if let Some(feed) = &self.feed {
            feed.reload_references();
        }
        let sheets = self.shell.sheets.clone();
        let screen = cx.entity();
        let view: AnyView = cx
            .new(|cx| ReferencesSheet::new(screen, sheets.clone(), cx))
            .into();
        sheets.update(cx, |sheets, cx| sheets.present(view, false, cx));
    }
}

/// One session on the line.
struct Node {
    id: Option<String>,
    label: Option<Relation>,
    title: String,
    detail: String,
    state: Option<RunState>,
}

impl Node {
    fn of(session: &Relative) -> Self {
        let delegated = session.relation == Relation::DelegatedTo;
        let standing = if delegated || !session.state.is_finished() {
            session.state.label().to_owned()
        } else {
            recent_time(session.updated_at, Utc::now())
        };
        Self {
            id: Some(session.id.clone()),
            label: Some(session.relation),
            title: session.title.clone(),
            detail: agent_detail(session, &standing),
            state: (delegated || !session.state.is_finished()).then_some(session.state),
        }
    }
}

/// `Codex · Done`
pub fn agent_detail(session: &Relative, standing: &str) -> String {
    match &session.agent {
        Some(agent) => format!("{} · {standing}", AgentKind(agent.clone()).display_name()),
        None => standing.to_owned(),
    }
}

impl ReferencesSheet {
    fn new(screen: Entity<SessionScreen>, sheets: Entity<Sheets>, cx: &mut Context<Self>) -> Self {
        cx.observe(&screen, |_, _, cx| cx.notify()).detach();
        Self {
            screen,
            sheets,
            asked: Vec::new(),
            all_delegated: false,
            all_referencing: false,
        }
    }

    fn resolve_paths(&mut self, references: &[Reference], cx: &mut Context<Self>) {
        let paths: Vec<String> = references
            .iter()
            .filter_map(|r| match r {
                Reference::Path { path, .. } => Some(path.clone()),
                Reference::Session { .. } => None,
            })
            .collect();
        if paths == self.asked {
            return;
        }
        self.asked = paths.clone();
        let screen = self.screen.clone();
        cx.defer(move |cx| {
            screen.update(cx, |screen, cx| screen.request_paths(paths, cx));
        });
    }

    /// The line: where the session came from, itself, what came of it.
    fn lineage(&self, relatives: &[Relative], this: Node, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.palette().clone();
        let delegated: Vec<&Relative> = with(relatives, Relation::DelegatedTo).collect();
        let finished: Vec<bool> = delegated.iter().map(|s| s.state.is_finished()).collect();
        let shown = fold_finished(&finished);
        let folded: Vec<RunState> = delegated
            .iter()
            .zip(&shown)
            .filter_map(|(session, shown)| (!shown).then_some(session.state))
            .collect();
        let nodes: Vec<Node> = with(relatives, Relation::DelegatedFrom)
            .chain(with(relatives, Relation::ContinuedFrom))
            .map(Node::of)
            .chain([this])
            .chain(with(relatives, Relation::ContinuedIn).map(Node::of))
            .chain(
                delegated
                    .iter()
                    .zip(shown)
                    .filter(|(_, shown)| *shown || self.all_delegated)
                    .map(|(session, _)| Node::of(session)),
            )
            .collect();
        let last = nodes.len() - 1;
        let more = (!folded.is_empty()).then(|| {
            let label = if self.all_delegated {
                "Show fewer".to_owned()
            } else {
                format!(
                    "{} more delegated · {}",
                    folded.len(),
                    shared_outcome(folded.iter().copied())
                )
            };
            div()
                .id("more-delegated")
                .min_h(px(40.))
                .pl(px(TEXT_LEFT))
                .flex()
                .items_center()
                .text_style(TextStyle::new(13.))
                .text_color(p.t300)
                .active(|s| s.opacity(0.6))
                .child(label)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.all_delegated = !this.all_delegated;
                    cx.notify();
                }))
        });
        div()
            .flex()
            .flex_col()
            .children(
                nodes
                    .into_iter()
                    .enumerate()
                    .map(|(n, node)| self.node(n, last, node, cx)),
            )
            .children(more)
            .into_any_element()
    }

    fn node(&self, n: usize, last: usize, node: Node, cx: &App) -> AnyElement {
        let p = cx.palette().clone();
        let color = node.label.map(|label| glyphs::relation_color(label, &p));
        let segment = |from: f32, to: f32| {
            div()
                .absolute()
                .left(px(LINE_X - 0.75))
                .top(relative(from))
                .h(relative(to - from))
                .w(px(1.5))
                .bg(p.grabber)
        };
        let dot = |size: f32| {
            div()
                .absolute()
                .left(px(LINE_X - size / 2.))
                .top(relative(0.5))
                .mt(px(-size / 2.))
                .size(px(size))
                .rounded_full()
        };
        let row = div()
            .id(SharedString::from(format!("lineage-{n}")))
            .relative()
            .w_full()
            .min_h(px(56.))
            .pl(px(TEXT_LEFT))
            .pr(px(20.))
            .py(px(7.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .when(n > 0, |row| row.child(segment(0., 0.5)))
            .when(n < last, |row| row.child(segment(0.5, 1.)))
            .child(match color {
                Some(color) => dot(11.).bg(p.bg).border_2().border_color(color),
                None => dot(13.).bg(p.fg),
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .children(node.label.zip(color).map(|(label, color)| {
                        div()
                            .text_style(TextStyle::new(11.).weight(600.).line_height(1.3))
                            .text_color(color)
                            .child(label.label())
                    }))
                    .child(
                        ellipsis(node.title)
                            .text_style(if node.label.is_none() {
                                TextStyle::new(15.5).weight(700.).line_height(1.3)
                            } else {
                                TextStyle::new(14.5).weight(500.).line_height(1.3)
                            })
                            .text_color(p.fg),
                    )
                    .child(
                        ellipsis(node.detail)
                            .text_style(TextStyle::new(12.).line_height(1.3))
                            .text_color(p.t300),
                    ),
            )
            .children(
                node.state
                    .map(|state| glyphs::session_state(state, 15., &p)),
            );
        match node.id {
            Some(id) => row
                .active(|s| s.bg(p.pressed))
                .on_click(open_related(
                    id,
                    self.screen.downgrade(),
                    self.sheets.clone(),
                ))
                .into_any_element(),
            None => row.into_any_element(),
        }
    }

    /// What the session uses and what refers to it, off the line.
    fn plain_references(
        &self,
        relatives: &[Relative],
        references: &[Reference],
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let p = cx.palette().clone();
        let session_row = |session: &Relative| {
            plain_row(
                format!("reference-{}", session.id),
                glyphs::relation_mark(session.relation),
                session.title.clone(),
                session.relation.label(),
                p.fg,
                cx,
            )
            .active(|s| s.bg(p.pressed))
            .on_click(open_related(
                session.id.clone(),
                self.screen.downgrade(),
                self.sheets.clone(),
            ))
            .into_any_element()
        };
        let media = self.screen.read(cx).media.clone();
        let paths = references.iter().filter_map(|reference| {
            let Reference::Path {
                path,
                is_directory,
                relation,
            } = reference
            else {
                return None;
            };
            let target = media
                .as_ref()
                .and_then(|m| Some((m.path_target_of(path)?, m.clone())));
            let color = if target.is_some() { p.fg } else { p.t400 };
            let glyph = if *is_directory { "folder" } else { "file-text" };
            let row = plain_row(
                format!("reference-{path}"),
                glyph,
                path.clone(),
                relation.label(),
                color,
                cx,
            );
            Some(match target {
                Some((target, media)) => row
                    .active(|s| s.bg(p.pressed))
                    .on_click(move |_, window, cx| media.open(target.clone(), window, cx))
                    .into_any_element(),
                None => row.into_any_element(),
            })
        });
        let mut rows: Vec<AnyElement> = with(relatives, Relation::Uses).map(session_row).collect();
        rows.extend(paths);
        let referencing: Vec<&Relative> = with(relatives, Relation::ReferencedBy).collect();
        if referencing.len() > REFERENCED_BY_SHOWN && !self.all_referencing {
            let relation = Relation::ReferencedBy;
            rows.push(
                plain_row(
                    "referenced-by".into(),
                    glyphs::relation_mark(relation),
                    sessions_label(referencing.len()),
                    relation.label(),
                    p.fg,
                    cx,
                )
                .active(|s| s.bg(p.pressed))
                .child(icon("chevron-right", 14., p.t400))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.all_referencing = true;
                    cx.notify();
                }))
                .into_any_element(),
            );
        } else {
            rows.extend(referencing.into_iter().map(session_row));
        }
        rows
    }
}

fn plain_row(
    id: String,
    glyph: &'static str,
    title: String,
    relation: &'static str,
    title_color: Hsla,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let p = cx.palette();
    div()
        .id(SharedString::from(id))
        .w_full()
        .min_h(px(52.))
        .pl(px(24.))
        .pr(px(20.))
        .py(px(7.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.))
        .child(icon(glyph, 15., p.t300))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    ellipsis(title)
                        .text_style(TextStyle::new(14.5).weight(500.).line_height(1.3))
                        .text_color(title_color),
                )
                .child(
                    div()
                        .text_style(TextStyle::new(12.).line_height(1.3))
                        .text_color(p.t300)
                        .child(relation),
                ),
        )
}

impl Render for ReferencesSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let screen = self.screen.read(cx);
        let relatives = screen.relatives.clone();
        let references = screen.streamed.references.clone();
        let state = screen.streamed.references_state;
        let title = screen.session_title(cx);
        let this = Node {
            id: None,
            label: None,
            title: title.clone(),
            detail: match screen.project_name(cx) {
                Some(project) => format!("This session · {project}"),
                None => "This session".to_owned(),
            },
            state: None,
        };
        self.resolve_paths(&references, cx);
        let note = |text: &'static str, color: Hsla| {
            div()
                .w_full()
                .px(px(20.))
                .py(px(12.))
                .text_style(text::HINT)
                .text_color(color)
                .child(text)
                .into_any_element()
        };
        let empty = relatives.is_empty() && references.is_empty();
        let status = match state {
            ReferencesState::Failed => Some(note("Failed to load references", p.destructive)),
            ReferencesState::Loading if empty => Some(
                div()
                    .w_full()
                    .py(px(14.))
                    .flex()
                    .justify_center()
                    .child(fluid_ui::spinner::spinner(p.t300, 14.))
                    .into_any_element(),
            ),
            ReferencesState::Loaded if empty => Some(note("No references yet", p.t300)),
            _ => None,
        };
        let on_line = relatives
            .iter()
            .any(|r| !matches!(r.relation, Relation::Uses | Relation::ReferencedBy));
        let lineage = on_line.then(|| self.lineage(&relatives, this, cx));
        let plain = self.plain_references(&relatives, &references, cx);
        let count = sessions_label(relatives.len());
        div()
            .flex()
            .flex_col()
            .child(titled_header(
                "References",
                format!("{title} · {count}"),
                &self.sheets,
                cx,
            ))
            .child(
                div()
                    .id("references")
                    .max_h(window.viewport_size().height * 0.7)
                    .overflow_y_scroll()
                    .pb(px(8.))
                    .flex()
                    .flex_col()
                    .children(status)
                    .children(lineage)
                    .when(on_line && !plain.is_empty(), |list| {
                        list.child(div().mx(px(20.)).my(px(8.)).h(px(0.5)).bg(p.border))
                    })
                    .children(plain),
            )
    }
}
