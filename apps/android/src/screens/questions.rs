//! The questions a session waits on, as a bottom sheet: one question at a
//! time, a chip per question, the options as radio buttons with the agent's
//! explanations, a free answer, Back and Skip.
use crate::m3::{self, ButtonKind, ChipTone, SchemeExt};
use crate::navigation::Field;
use crate::phone::Phone;
use gpui::{div, prelude::*, px, relative, AnyElement, Context, IntoElement, SharedString};
use ios::services::conversation::time_left;

impl Phone {
    pub(crate) fn question_sheet(&mut self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let s = cx.scheme().clone();
        let (Some(session), Some(waiting)) = (self.store.session(id), self.store.waiting.get(id))
        else {
            return div().into_any_element();
        };
        let flow = &waiting.flow;
        let question = flow.current();
        let header = div()
            .flex_none()
            .px(px(24.))
            .pb(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .line_height(relative(1.3))
                    .child(m3::text(div(), 22., 400.).child(flow.heading()))
                    .child(
                        m3::text(div(), 14., 400.)
                            .text_color(s.on_surface_variant)
                            .child(session.agent.display_name()),
                    ),
            )
            .child(m3::timer(time_left(waiting.timeout_at, Phone::now()), &s));
        let steps = flow.tabs();
        let chips = (!steps.is_empty()).then(|| {
            div()
                .flex_none()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .px(px(24.))
                .pt(px(6.))
                .pb(px(10.))
                .children(steps.into_iter().enumerate().map(|(n, step)| {
                    let tone = if step.is_answered {
                        ChipTone::Selected
                    } else if step.is_current {
                        ChipTone::Current
                    } else {
                        ChipTone::Outlined
                    };
                    let id = id.to_owned();
                    m3::chip(
                        ("question-step", n),
                        tone,
                        step.is_answered
                            .then(|| m3::icon("check", 16., s.on_secondary_container)),
                        step.label,
                        &s,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.step(
                            &id,
                            |flow| {
                                flow.open(n);
                                None
                            },
                            cx,
                        )
                    }))
                }))
        });
        let options = question.options.iter().enumerate().map(|(n, option)| {
            let (label, recommended) = option.shown();
            let id = id.to_owned();
            radio_row(
                ("question-option", n),
                flow.is_selected(n),
                div()
                    .child(
                        m3::text(div(), 16., 500.)
                            .line_height(relative(1.4))
                            .child(label.to_owned())
                            .when(recommended, |l| {
                                l.child(
                                    m3::text(div(), 11., 600.)
                                        .ml(px(6.))
                                        .h(px(20.))
                                        .px(px(8.))
                                        .rounded(px(6.))
                                        .bg(s.tertiary_container)
                                        .text_color(s.on_tertiary_container)
                                        .flex()
                                        .items_center()
                                        .child("Recommended"),
                                )
                            })
                            .flex()
                            .flex_wrap()
                            .items_center(),
                    )
                    .when(!option.description.is_empty(), |d| {
                        d.child(
                            m3::text(div(), 14., 400.)
                                .mt(px(2.))
                                .line_height(relative(1.45))
                                .text_color(s.on_surface_variant)
                                .child(option.description.clone()),
                        )
                    })
                    .into_any_element(),
                &s,
            )
            .on_click(cx.listener(move |this, _, _, cx| this.step(&id, |flow| flow.pick(n), cx)))
            .into_any_element()
        });
        let typed = flow.other_text().to_owned();
        let other = {
            let focus_id = id.to_owned();
            let content = if typed.is_empty() {
                m3::text(div(), 16., 400.)
                    .text_color(s.on_surface_variant)
                    .child("Other…")
            } else {
                m3::text(div(), 16., 500.)
                    .line_height(relative(1.4))
                    .child(typed)
            };
            let submit = flow.shows_submit_arrow().then(|| {
                let id = id.to_owned();
                div()
                    .id("question-other-submit")
                    .size(px(40.))
                    .flex_none()
                    .rounded_full()
                    .bg(s.primary)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(m3::icon("arrow-up", 20., s.on_primary))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.step(&id, |flow| flow.confirm(), cx)
                    }))
            });
            radio_row(
                "question-other",
                flow.is_other_selected(),
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(content))
                    .children(submit)
                    .into_any_element(),
                &s,
            )
            .on_click(
                cx.listener(move |this, _, _, cx| this.focus(Field::Other(focus_id.clone()), cx)),
            )
        };
        let back = (flow.index() > 0).then(|| {
            let id = id.to_owned();
            m3::button("question-back", ButtonKind::Text, &s)
                .child(m3::icon("arrow-left", 16., s.primary))
                .child("Back")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.step(
                        &id,
                        |flow| {
                            flow.open(flow.index().saturating_sub(1));
                            None
                        },
                        cx,
                    )
                }))
        });
        let confirm = flow.shows_confirm().then(|| {
            let id = id.to_owned();
            let enabled = flow.can_confirm();
            m3::button("question-confirm", ButtonKind::Filled, &s)
                .when(!enabled, |b| b.opacity(0.38))
                .child(flow.confirm_title())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if enabled {
                        this.step(&id, |flow| flow.confirm(), cx)
                    }
                }))
        });
        let skip = {
            let id = id.to_owned();
            m3::button("question-skip", ButtonKind::Text, &s)
                .child("Skip")
                .child(m3::icon("arrow-right", 16., s.primary))
                .on_click(cx.listener(move |this, _, _, cx| this.step(&id, |flow| flow.skip(), cx)))
        };
        let footer = div()
            .flex_none()
            .flex()
            .items_center()
            .px(px(16.))
            .pt(px(12.))
            .pb(px(12. + self.insets.floor()))
            .child(div().flex_1().flex().children(back))
            .children(confirm)
            .child(skip);
        let content = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .children(chips)
            .child(
                div()
                    .id(SharedString::from(format!("question-body-{id}")))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        m3::text(div(), 18., 500.)
                            .px(px(24.))
                            .pt(px(6.))
                            .pb(px(12.))
                            .line_height(relative(1.5))
                            .child(question.question.clone()),
                    )
                    .children(options.collect::<Vec<_>>())
                    .child(other),
            )
            .child(footer)
            .into_any_element();
        let phone = cx.entity().downgrade();
        m3::bottom_sheet(
            self.insets.top + 80.,
            move |_, cx| {
                phone.update(cx, |this, cx| this.dismiss_sheet(cx)).ok();
            },
            content,
            &s,
        )
    }
}

/// An option with its radio button.
fn radio_row(
    id: impl Into<gpui::ElementId>,
    on: bool,
    content: AnyElement,
    s: &m3::Scheme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_start()
        .gap(px(14.))
        .px(px(24.))
        .py(px(12.))
        .active(|r| r.bg(gpui::hsla(0., 0., 0., 0.06)))
        .child(m3::radio(on, s))
        .child(div().flex_1().min_w_0().child(content))
}
