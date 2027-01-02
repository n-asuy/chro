//! The sheet that answers a waiting session's questions from the Inbox: a tab
//! per question, the options with their descriptions, Other, Back and Skip.
use super::waiting::WaitingApprovals;
use crate::screens::session::question_flow::view::{
    question_parts, sync_other_input, Countdown, QuestionHost,
};
use crate::screens::session::question_flow::QuestionFlow;
use crate::services::conversation::ApprovalResponse;
use crate::shell::Sheets;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::text_input::TextInput;
use gpui::{div, prelude::*, px, App, Context, Entity, IntoElement, Pixels, Window};

pub struct AnswerSheet {
    waiting: Entity<WaitingApprovals>,
    session_id: String,
    approval_id: String,
    /// The asking agent's name.
    agent: String,
    other_input: Entity<TextInput>,
    sheets: Entity<Sheets>,
    closed: bool,
}

impl AnswerSheet {
    /// Opens the sheet; `on_other` puts the caret in the Other field.
    #[allow(clippy::too_many_arguments)]
    pub fn present(
        waiting: Entity<WaitingApprovals>,
        session_id: String,
        approval_id: String,
        agent: String,
        on_other: bool,
        sheets: Entity<Sheets>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let other_input = TextInput::build(cx, "Type your own answer");
        other_input.update(cx, |input, _| input.set_bare(true));
        let host = sheets.clone();
        let view = cx.new(|cx| {
            Self::new(
                waiting,
                session_id,
                approval_id,
                agent,
                other_input.clone(),
                host,
                cx,
            )
        });
        sheets.update(cx, |sheets, cx| sheets.present(view.into(), false, cx));
        if on_other {
            let focus = other_input.read(cx).focus_handle();
            // The field takes the keyboard once the sheet has drawn it.
            window.on_next_frame(move |window, cx| {
                window.focus(&focus, cx);
                window.request_virtual_keyboard();
            });
        }
    }

    fn new(
        waiting: Entity<WaitingApprovals>,
        session_id: String,
        approval_id: String,
        agent: String,
        other_input: Entity<TextInput>,
        sheets: Entity<Sheets>,
        cx: &mut Context<Self>,
    ) -> Self {
        // Answered, timed out or answered elsewhere: nothing is left to ask.
        cx.observe(&waiting, |this: &mut Self, _, cx| {
            if this.flow(cx).is_none() && !this.closed {
                this.closed = true;
                this.sheets.update(cx, |sheets, cx| sheets.dismiss(cx));
            }
            cx.notify();
        })
        .detach();
        cx.observe(&other_input, |this: &mut Self, input, cx| {
            let text = input.read(cx).content().to_owned();
            if this.flow(cx).is_some_and(|flow| flow.other_text() != text) {
                let session_id = this.session_id.clone();
                this.waiting.update(cx, |waiting, cx| {
                    waiting.step(
                        &session_id,
                        |flow| {
                            flow.set_other_text(text);
                            None
                        },
                        cx,
                    )
                });
            }
        })
        .detach();
        // Return in the Other field answers a single-select question with it.
        let this = cx.entity().downgrade();
        other_input.update(cx, |input, _| {
            input.set_on_submit(move |_, window, cx| {
                this.update(cx, |this, cx| {
                    if this
                        .flow(cx)
                        .is_some_and(|flow| !flow.current().multi_select)
                    {
                        this.step(QuestionFlow::confirm, window, cx);
                    }
                })
                .ok();
            })
        });
        let sheet = Self {
            waiting,
            session_id,
            approval_id,
            agent,
            other_input,
            sheets,
            closed: false,
        };
        if let Some(flow) = sheet.flow(cx) {
            sync_other_input(&sheet.other_input, &flow, cx);
        }
        sheet
    }
}

impl QuestionHost for AnswerSheet {
    const QUESTION_SIZE: f32 = 16.;

    /// None once the session no longer asks what the sheet was opened for.
    fn flow(&self, cx: &App) -> Option<QuestionFlow> {
        let waiting = self.waiting.read(cx);
        let approval = &waiting.approval(&self.session_id)?.approval;
        (approval.approval_id() == self.approval_id)
            .then(|| waiting.flow(&self.approval_id).cloned())
            .flatten()
    }

    fn other_input(&self) -> Entity<TextInput> {
        self.other_input.clone()
    }

    fn step(
        &mut self,
        change: impl FnOnce(&mut QuestionFlow) -> Option<ApprovalResponse>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.waiting.read(cx).is_responding(&self.approval_id) {
            return;
        }
        let Some(step) = self.flow(cx).map(|flow| flow.index()) else {
            return;
        };
        let session_id = self.session_id.clone();
        self.waiting
            .update(cx, |waiting, cx| waiting.step(&session_id, change, cx));
        let Some(flow) = self.flow(cx) else {
            return;
        };
        sync_other_input(&self.other_input, &flow, cx);
        if flow.index() != step || self.waiting.read(cx).is_responding(&self.approval_id) {
            // The keyboard was up for the question that is left.
            window.blur(cx);
        }
        cx.notify();
    }
}

/// The content's height in a sheet that covers most of the screen and leaves
/// the Inbox in reach above it, whether or not the keyboard is up.
fn content_height(window: &mut Window) -> Pixels {
    const GRABBER: f32 = 13.;
    let keyboard = crate::bridge::keyboard::live_ime_bottom(window);
    // The sheet's own padding under its content.
    let below = if keyboard > px(0.) {
        (keyboard + px(12.)).max(px(30.))
    } else {
        px(30.)
    };
    window.viewport_size().height * 0.82 - px(GRABBER) - below
}

impl Render for AnswerSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some((flow, parts)) = self.flow(cx).zip(question_parts(self, window, cx)) else {
            return div();
        };
        let p = cx.palette().clone();
        let waiting = self.waiting.read(cx);
        let timeout_at = waiting
            .approval(&self.session_id)
            .and_then(|waiting| waiting.timeout_at);
        let responding = waiting.is_responding(&self.approval_id);
        div()
            .w_full()
            .h(content_height(window))
            .flex()
            .flex_col()
            .when(responding, |sheet| sheet.opacity(0.7))
            .child(
                div()
                    .px(px(20.))
                    .pt(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_style(TextStyle::new(15.).weight(650.))
                            .text_color(p.fg)
                            .child(flow.heading()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .text_style(TextStyle::new(12.5))
                            .text_color(p.t300)
                            .child(self.agent.clone())
                            .when_some(timeout_at, |line, at| {
                                line.child("·").child(Countdown::new(at, p.t300))
                            }),
                    ),
            )
            .children(
                parts
                    .tabs
                    .map(|tabs| div().w_full().px(px(20.)).pt(px(12.)).child(tabs)),
            )
            .child(
                parts
                    .body
                    .flex_1()
                    .min_h_0()
                    .px(px(16.))
                    .pt(px(14.))
                    .pb(px(16.)),
            )
            .child(
                div()
                    .px(px(16.))
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(p.border)
                    .child(parts.footer),
            )
    }
}
