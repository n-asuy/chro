//! The Inbox destination: the questions waiting on the user, answerable in
//! place when their options need no explanation, then the unread results.
use super::sessions::{agent_mark, dot};
use crate::m3::{self, ButtonKind, ChipTone, Scheme, SchemeExt};
use crate::navigation::{Field, InboxFilter, Sheet};
use crate::phone::Phone;
use gpui::{div, prelude::*, px, relative, AnyElement, Context, IntoElement, SharedString};
use ios::screens::sessions::attention::InboxItem;
use ios::screens::sessions::layout::recent_time;
use ios::services::conversation::{time_left, Relation};
use ios::theme::ThemeExt;
use ios::ui::glyphs::{relation_color, relation_mark};

impl Phone {
    pub(crate) fn inbox_screen(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = cx.scheme().clone();
        let inbox = self.store.inbox();
        let filter = self.nav.inbox_filter;
        let chip = |id: &'static str, this: InboxFilter, label: String, cx: &mut Context<Self>| {
            let selected = filter == this;
            m3::chip(
                id,
                if selected {
                    ChipTone::Selected
                } else {
                    ChipTone::Outlined
                },
                selected.then(|| m3::icon("check", 16., s.on_secondary_container)),
                label,
                &s,
            )
            .on_click(cx.listener(move |phone, _, _, cx| {
                phone.nav.inbox_filter = this;
                cx.notify();
            }))
        };
        let chips = div()
            .flex()
            .gap(px(8.))
            .px(px(16.))
            .pt(px(4.))
            .pb(px(8.))
            .child(chip(
                "filter-waiting",
                InboxFilter::NeedsYou,
                format!("Needs you {}", inbox.waiting.len()),
                cx,
            ))
            .child(chip(
                "filter-unread",
                InboxFilter::Unread,
                format!("Unread {}", inbox.unread.len()),
                cx,
            ))
            .child(chip("filter-all", InboxFilter::All, "All".into(), cx));
        let scroll = self.list_scroll("inbox");
        let mut list = div()
            .id("inbox-list")
            .track_scroll(&scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb(px(16.));
        if filter != InboxFilter::Unread && !inbox.waiting.is_empty() {
            list = list
                .child(m3::list_heading(
                    format!("Needs you · {}", inbox.waiting.len()),
                    s.amber_text,
                ))
                .child(
                    div().mx(px(12.)).flex().flex_col().gap(px(8.)).children(
                        inbox
                            .waiting
                            .iter()
                            .map(|item| self.question_block(item, cx))
                            .collect::<Vec<_>>(),
                    ),
                );
        }
        if filter != InboxFilter::NeedsYou && !inbox.unread.is_empty() {
            list = list.child(m3::list_heading(
                format!("Unread · {}", inbox.unread.len()),
                s.primary,
            ));
            for item in &inbox.unread {
                list = list.child(self.result_row(item, cx));
            }
        }
        let bar = m3::AppBar {
            navigation: None,
            title: "Inbox".into(),
            subtitle: None,
            actions: vec![
                m3::icon_button("inbox-more", m3::more_dots(s.on_surface_variant))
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
            .child(chips)
            .child(list)
            .into_any_element()
    }

    /// A question as a block of its own: who asks, the time left, the
    /// question, and its options or a way into the conversation.
    fn question_block(&self, item: &InboxItem, cx: &mut Context<Self>) -> AnyElement {
        let s = cx.scheme().clone();
        let Some(session) = self.store.session(&item.id) else {
            return div().into_any_element();
        };
        let waiting = self.store.waiting.get(&item.id);
        let p = cx.palette();
        let origin: AnyElement = match session
            .delegated_from_id
            .as_deref()
            .and_then(|id| self.store.session(id))
        {
            Some(delegator) => {
                let color = relation_color(Relation::DelegatedFrom, p);
                div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .text_color(color)
                    .child(m3::icon(relation_mark(Relation::DelegatedFrom), 12., color))
                    .child(m3::line(delegator.display_title().to_owned()))
                    .into_any_element()
            }
            None => m3::line(
                self.store
                    .project_name(&session.project_id)
                    .unwrap_or_default()
                    .to_owned(),
            )
            .into_any_element(),
        };
        let header = m3::text(div(), 13., 400.)
            .flex()
            .items_center()
            .gap(px(8.))
            .text_color(s.on_surface_variant)
            .child(agent_mark(session, 18., &s))
            .child(div().flex_1().min_w_0().flex().child(origin))
            .children(waiting.map(|w| m3::timer(time_left(w.timeout_at, Phone::now()), &s)));
        let block = div()
            .rounded(px(16.))
            .bg(s.surface_container)
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(header)
            .child(
                m3::text(div(), 16., 600.)
                    .line_height(relative(1.35))
                    .child(session.display_title().to_owned()),
            );
        let Some(waiting) = waiting else {
            return block.into_any_element();
        };
        let flow = &waiting.flow;
        let block = block.child(
            m3::text(div(), 14., 400.)
                .line_height(relative(1.5))
                .text_color(s.on_surface_variant)
                .line_clamp(3)
                .text_ellipsis()
                .child(flow.current().question.clone()),
        );
        let id = session.id.clone();
        let open = {
            let id = id.clone();
            m3::button("inbox-open", ButtonKind::Text, &s)
                .child("Open")
                .on_click(cx.listener(move |this, _, _, cx| this.open(&id, cx)))
        };
        if !flow.is_plain() {
            return block
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            m3::text(div(), 14., 500.)
                                .flex_1()
                                .text_color(s.on_surface_variant)
                                .child(flow.heading()),
                        )
                        .child(open),
                )
                .into_any_element();
        }
        let options = flow
            .current()
            .options
            .iter()
            .enumerate()
            .map(|(n, option)| {
                let id = id.clone();
                let selected = flow.is_selected(n);
                option_button(
                    SharedString::from(format!("option-{}-{n}", id)),
                    option.shown().0.to_owned(),
                    selected,
                    false,
                    &s,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.step(
                        &id,
                        |flow| {
                            flow.choose(n);
                            None
                        },
                        cx,
                    )
                }))
                .into_any_element()
            })
            .collect::<Vec<_>>();
        let typed = flow.other_text().trim().to_owned();
        let other = {
            let id = id.clone();
            let has_typed = !typed.is_empty();
            option_button(
                SharedString::from(format!("option-{id}-other")),
                if has_typed {
                    typed
                } else {
                    "Other…".to_owned()
                },
                has_typed,
                !has_typed,
                &s,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open(&id, cx);
                this.focus(Field::Other(id.clone()), cx);
            }))
        };
        let can_send = flow.can_confirm();
        let send = {
            let id = id.clone();
            m3::button("inbox-send", ButtonKind::Filled, &s)
                .when(!can_send, |b| b.opacity(0.38))
                .child("Send")
                .on_click(cx.listener(move |this, _, _, cx| {
                    if can_send {
                        this.step(&id, |flow| flow.confirm(), cx);
                    }
                }))
        };
        block
            .children(options)
            .child(other)
            .child(
                div()
                    .mt(px(2.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(open)
                    .child(send),
            )
            .into_any_element()
    }

    /// An unread result: the session, its project and outcome, and when.
    fn result_row(&self, item: &InboxItem, cx: &mut Context<Self>) -> AnyElement {
        let s = cx.scheme().clone();
        let Some(session) = self.store.session(&item.id) else {
            return div().into_any_element();
        };
        let project = self
            .store
            .project_name(&session.project_id)
            .unwrap_or_default();
        let id = session.id.clone();
        div()
            .id(gpui::ElementId::Name(
                format!("result-{}", session.id).into(),
            ))
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(16.))
            .py(px(10.))
            .min_h(px(72.))
            .active(|r| r.bg(gpui::hsla(0., 0., 0., 0.06)))
            .child(m3::avatar(agent_mark(session, 20., &s), 40., &s))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .line_height(relative(1.35))
                    .child(m3::text(
                        m3::line(session.display_title().to_owned()),
                        16.,
                        600.,
                    ))
                    .child(
                        m3::text(
                            m3::line(format!("{project} · {}", item.state.label())),
                            14.,
                            400.,
                        )
                        .text_color(s.on_surface_variant),
                    ),
            )
            .child(
                m3::text(div(), 12., 400.)
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(6.))
                    .text_color(s.on_surface_variant)
                    .child(recent_time(session.updated_at, Phone::now()))
                    .child(dot(s.primary)),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.open(&id, cx)))
            .into_any_element()
    }

    pub(crate) fn show_references(&mut self, id: &str, cx: &mut Context<Self>) {
        self.present(Sheet::References(id.to_owned()), cx);
    }
}

/// A full-width answer: outlined, filled with a check once chosen, dashed
/// for the free answer not yet given.
fn option_button(
    id: SharedString,
    label: String,
    selected: bool,
    placeholder: bool,
    s: &Scheme,
) -> gpui::Stateful<gpui::Div> {
    let button = m3::text(div(), 15., if placeholder { 400. } else { 500. })
        .id(id)
        .min_h(px(48.))
        .rounded(px(24.))
        .px(px(16.))
        .py(px(10.))
        .flex()
        .items_center()
        .gap(px(10.))
        .line_height(relative(1.35));
    let button = if selected {
        button
            .bg(s.secondary_container)
            .text_color(s.on_secondary_container)
            .child(m3::icon("check", 18., s.on_secondary_container))
    } else if placeholder {
        button
            .border_1()
            .border_dashed()
            .border_color(s.outline)
            .text_color(s.on_surface_variant)
    } else {
        button
            .border_1()
            .border_color(s.outline)
            .text_color(s.on_surface)
            .active(|b| b.bg(gpui::hsla(0., 0., 0., 0.06)))
    };
    button.child(div().flex_1().min_w_0().child(label))
}
