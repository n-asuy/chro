//! A conversation: the prompts, the replies and the sessions a turn
//! delegated (with how each stands), and the composer under them with the
//! state of the delegations above it.
use super::sessions::{agent_mark, dot, state_mark};
use crate::lineage::delegated_heading;
use crate::m3::{self, ChipTone, Scheme, SchemeExt};
use crate::navigation::{Field, Navigation};
use crate::phone::Phone;
use crate::store::Entry;
use gpui::{div, prelude::*, px, relative, AnyElement, Context, IntoElement, Window};
use ios::screens::session::markdown::{markdown, MarkdownStyle};
use ios::screens::sessions::layout::RunState;
use ios::screens::sessions::list::needs_you;
use ios::services::conversation::Relation;
use ios::services::sessions::SessionSummary;
use ios::theme::ThemeExt;
use ios::ui::glyphs::{relation_color, relation_mark};

impl Phone {
    pub(crate) fn conversation(
        &mut self,
        id: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = cx.scheme().clone();
        let Some(session) = self.store.session(id).cloned() else {
            return div().into_any_element();
        };
        let bar = m3::AppBar {
            navigation: Some(
                m3::icon_button(
                    "conversation-back",
                    m3::icon("arrow-left", 24., s.on_surface),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.back(cx);
                }))
                .into_any_element(),
            ),
            title: session.display_title().to_owned().into(),
            subtitle: Some(self.origin_line(&session, cx)),
            actions: vec![
                m3::icon_button(
                    "conversation-files",
                    m3::icon("file-text", 22., s.on_surface_variant),
                )
                .into_any_element(),
                m3::icon_button(
                    "conversation-panel",
                    m3::icon("panel-right", 22., s.on_surface_variant),
                )
                .into_any_element(),
                m3::icon_button("conversation-more", m3::more_dots(s.on_surface_variant))
                    .on_click(cx.listener(|this, _, _, cx| this.open_menu(cx)))
                    .into_any_element(),
            ],
        }
        .render(&s);
        let entries = self.store.entries(id);
        let feed = div()
            .id("conversation-feed")
            .track_scroll(&self.conversation_scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(16.))
            .pt(px(12.))
            .pb(px(12.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .children(
                entries
                    .iter()
                    .enumerate()
                    .map(|(n, entry)| self.entry(id, n, entry, cx))
                    .collect::<Vec<_>>(),
            );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(bar)
            .child(feed)
            .child(self.composer(&session, cx))
            .into_any_element()
    }

    /// Under the title: the session this one continues or was delegated by
    /// (a tap opens it), else its project.
    fn origin_line(&self, session: &SessionSummary, cx: &mut Context<Self>) -> AnyElement {
        let relations = self.store.relations(&session.id);
        let related = |wanted: Relation| {
            relations
                .iter()
                .find(|(relation, _)| *relation == wanted)
                .map(|(relation, s)| (*relation, s.display_title().to_owned(), Some(s.id.clone())))
        };
        let source = related(Relation::ContinuedFrom)
            .or_else(|| {
                let title = session.forked_from_title.clone()?;
                Some((Relation::ContinuedFrom, title, None))
            })
            .or_else(|| related(Relation::DelegatedFrom));
        let Some((relation, title, id)) = source else {
            return m3::line(
                self.store
                    .project_name(&session.project_id)
                    .unwrap_or_default()
                    .to_owned(),
            )
            .into_any_element();
        };
        let color = relation_color(relation, cx.palette());
        div()
            .id("conversation-origin")
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(3.))
            .text_color(color)
            .child(m3::icon(relation_mark(relation), 12., color))
            .child(m3::line(title))
            .when_some(id, |line, id| {
                line.on_click(cx.listener(move |this, _, _, cx| this.open(&id, cx)))
            })
            .into_any_element()
    }

    fn entry(&self, id: &str, n: usize, entry: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let s = cx.scheme().clone();
        match entry {
            Entry::Prompt(text) => div()
                .flex()
                .justify_end()
                .child(
                    m3::text(div(), 16., 400.)
                        .max_w(relative(0.82))
                        .line_height(relative(1.5))
                        .px(px(16.))
                        .py(px(10.))
                        .bg(s.primary_container)
                        .text_color(s.on_primary_container)
                        .rounded_tl(px(20.))
                        .rounded_tr(px(20.))
                        .rounded_bl(px(20.))
                        .rounded_br(px(4.))
                        .child(text.clone()),
                )
                .into_any_element(),
            Entry::Reply(text) => div()
                .line_height(relative(1.6))
                .child(markdown(
                    format!("reply-{id}-{n}"),
                    text,
                    MarkdownStyle::new(16., s.on_surface),
                    cx,
                ))
                .into_any_element(),
            Entry::Delegated(ids) => self.delegation_steps(id, n, ids, cx),
        }
    }

    /// `Delegated 4 sessions`, foldable, and each session as it stands.
    fn delegation_steps(
        &self,
        id: &str,
        n: usize,
        ids: &[String],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = cx.scheme().clone();
        let p = cx.palette();
        let key = format!("{id}-{n}");
        let folded = self.nav.folded_steps.contains(&key);
        let color = relation_color(Relation::DelegatedTo, p);
        let heading = m3::text(div(), 14., 400.)
            .id(gpui::ElementId::Name(format!("steps-{key}").into()))
            .flex()
            .items_center()
            .gap(px(6.))
            .text_color(s.on_surface_variant)
            .child(m3::icon(relation_mark(Relation::DelegatedTo), 16., color))
            .child(delegated_heading(ids.len()))
            .child(m3::icon(
                if folded {
                    "chevron-right"
                } else {
                    "chevron-down"
                },
                16.,
                s.on_surface_variant,
            ))
            .on_click(cx.listener(move |this, _, _, cx| {
                Navigation::toggle(&mut this.nav.folded_steps, &key);
                cx.notify();
            }));
        let sessions = (!folded).then(|| {
            div()
                .ml(px(7.))
                .pl(px(14.))
                .border_l_2()
                .border_color(s.outline_variant)
                .flex()
                .flex_col()
                .gap(px(8.))
                .children(
                    ids.iter()
                        .filter_map(|kid| self.store.session(kid))
                        .map(|kid| delegated_line(kid, &s, cx))
                        .collect::<Vec<_>>(),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(heading)
            .children(sessions)
            .into_any_element()
    }

    /// The delegations' state over the field, then the field: its text,
    /// attachments, the agent, dictation and send (or stop).
    fn composer(&self, session: &SessionSummary, cx: &mut Context<Self>) -> AnyElement {
        let s = cx.scheme().clone();
        let id = session.id.clone();
        let counts = self.store.delegation_counts(&id);
        let draft = self.nav.draft(&id).to_owned();
        let editing = self.nav.field == Some(Field::Composer(id.clone()));
        let chips = (counts.total > 0).then(|| {
            let references = |chip: gpui::Stateful<gpui::Div>, cx: &mut Context<Self>| {
                let id = id.clone();
                chip.on_click(cx.listener(move |this, _, _, cx| this.show_references(&id, cx)))
            };
            let mut row = div().flex().gap(px(8.)).px(px(4.)).pb(px(10.));
            if counts.waiting > 0 {
                row = row.child(references(
                    m3::chip(
                        "delegations-waiting",
                        ChipTone::Amber,
                        Some(dot(s.amber_text)),
                        needs_you(counts.waiting),
                        &s,
                    ),
                    cx,
                ));
            }
            if counts.working > 0 {
                row = row.child(references(
                    m3::chip(
                        "delegations-working",
                        ChipTone::Outlined,
                        Some(m3::loading_indicator(
                            "delegations-working-mark",
                            12.,
                            s.primary,
                        )),
                        format!("{} working", counts.working),
                        &s,
                    ),
                    cx,
                ));
            }
            let color = relation_color(Relation::DelegatedTo, cx.palette());
            row.child(references(
                m3::chip(
                    "delegations",
                    ChipTone::Outlined,
                    Some(m3::icon(relation_mark(Relation::DelegatedTo), 15., color)),
                    counts.total.to_string(),
                    &s,
                ),
                cx,
            ))
        });
        let text = m3::text(div(), 16., 400.)
            .id("composer-text")
            .px(px(12.))
            .pb(px(10.))
            .min_h(px(24.))
            .line_height(relative(1.5))
            .line_clamp(6)
            .map(|t| {
                if draft.is_empty() {
                    t.text_color(s.on_surface_variant)
                        .child("Message, @ files, / skills")
                } else {
                    t.text_color(s.on_surface)
                        .when(editing && self.nav.composing, |t| t.underline())
                        .child(draft.clone())
                }
            })
            .on_click({
                let id = id.clone();
                cx.listener(move |this, _, _, cx| this.focus(Field::Composer(id.clone()), cx))
            });
        let running = RunState::of(session) == RunState::Running;
        let action = if running {
            let id = id.clone();
            div()
                .id("composer-stop")
                .size(px(48.))
                .flex_none()
                .rounded_full()
                .bg(s.primary)
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(14.)).rounded(px(3.)).bg(s.on_primary))
                .on_click(cx.listener(move |this, _, _, cx| this.stop(&id, cx)))
                .into_any_element()
        } else {
            let can_send = !draft.trim().is_empty();
            let id = id.clone();
            div()
                .id("composer-send")
                .size(px(48.))
                .flex_none()
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .map(|b| {
                    if can_send {
                        b.bg(s.primary)
                            .child(m3::icon("arrow-up", 22., s.on_primary))
                    } else {
                        b.bg(s.surface_container_highest)
                            .opacity(0.7)
                            .child(m3::icon("arrow-up", 22., s.on_surface_variant))
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| this.send(&id, cx)))
                .into_any_element()
        };
        let small_button = |name: &'static str, glyph: &'static str| {
            div()
                .id(name)
                .size(px(40.))
                .flex_none()
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .child(m3::icon(glyph, 22., s.on_surface_variant))
        };
        let model = m3::text(div(), 14., 500.)
            .h(px(32.))
            .px(px(10.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .gap(px(6.))
            .text_color(s.on_surface_variant)
            .child(agent_mark(session, 16., &s))
            .child(session.agent.display_name())
            .child(m3::icon("chevron-down", 14., s.on_surface_variant));
        let field = div()
            .rounded(px(28.))
            .bg(s.surface_container_high)
            .pt(px(12.))
            .px(px(8.))
            .pb(px(8.))
            .child(text)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(small_button("composer-attach", "plus"))
                    .child(model)
                    .child(div().flex_1())
                    .child(small_button("composer-dictate", "mic"))
                    .child(action),
            );
        div()
            .flex_none()
            .px(px(12.))
            .pt(px(8.))
            .pb(px(8. + self.insets.floor()))
            .children(chips)
            .child(field)
            .into_any_element()
    }
}

/// One delegated session in the steps: how it stands and its title.
fn delegated_line(kid: &SessionSummary, s: &Scheme, cx: &mut Context<Phone>) -> AnyElement {
    let state = RunState::of(kid);
    let mark = match state {
        RunState::NeedsInput => dot(s.amber),
        RunState::Running => m3::loading_indicator(
            gpui::ElementId::Name(format!("step-{}", kid.id).into()),
            12.,
            s.primary,
        ),
        other => div()
            .size(px(12.))
            .flex()
            .items_center()
            .justify_center()
            .child(state_mark(&kid.id, other, s))
            .into_any_element(),
    };
    let id = kid.id.clone();
    m3::text(div(), 14., 400.)
        .id(gpui::ElementId::Name(
            format!("delegated-{}", kid.id).into(),
        ))
        .flex()
        .items_center()
        .gap(px(8.))
        .child(div().w(px(12.)).flex().justify_center().child(mark))
        .child(m3::line(kid.display_title().to_owned()).flex_1())
        .when(state == RunState::NeedsInput, |l| {
            l.child(
                m3::text(div(), 12., 600.)
                    .flex_none()
                    .text_color(s.amber_text)
                    .child(state.label()),
            )
        })
        .on_click(cx.listener(move |this, _, _, cx| this.open(&id, cx)))
        .into_any_element()
}
