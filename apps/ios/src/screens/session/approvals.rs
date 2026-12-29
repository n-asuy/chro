//! The card that takes the composer's place while a turn waits: the agent's
//! questions, or a tool call's approval as one non-skippable choice. The
//! composer and its chips step aside until it is answered.
use super::question_flow::view::{
    asked, choice, policy_line, question_parts, sandbox_badge, sync_other_input, tool_params,
    Choice, Countdown, QuestionHost,
};
use super::question_flow::QuestionFlow;
use super::SessionScreen;
use crate::services::conversation::{ApprovalResponse, McpPrompt};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::elevation::floating_card;
use crate::ui::text_input::TextInput;
use gpui::{div, prelude::*, px, AnyElement, App, Context, Entity, Pixels, SharedString, Window};

/// The frame both approvals share: what is asked and the time left, then the content.
fn frame(
    screen: &SessionScreen,
    heading: String,
    content: Vec<AnyElement>,
    cx: &Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette();
    floating_card(div(), cx)
        .w_full()
        .px(px(12.))
        .pt(px(14.))
        .pb(px(8.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .rounded(px(24.))
        .when(screen.is_responding, |card| card.opacity(0.7))
        .child(
            div()
                .px(px(4.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .text_style(TextStyle::new(12.))
                .text_color(p.t300)
                .child(
                    div()
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(heading),
                )
                .child(div().flex_1())
                .children(
                    screen
                        .streamed
                        .approval_timeout_at
                        .map(|at| Countdown::new(at, p.t200)),
                ),
        )
        .children(content)
        .into_any_element()
}

/// Applies a step of the question flow; the last answer responds.
fn update_flow(
    screen: &mut SessionScreen,
    window: Option<&mut Window>,
    change: impl FnOnce(&mut QuestionFlow) -> Option<ApprovalResponse>,
    cx: &mut Context<SessionScreen>,
) {
    let Some((approval_id, flow)) = &mut screen.question else {
        return;
    };
    let step = flow.index();
    let outcome = change(flow);
    let (approval_id, flow) = (approval_id.clone(), flow.clone());
    sync_other_input(&screen.other_input, &flow, cx);
    if outcome.is_some() || flow.index() != step {
        // The keyboard was up for the question that is left.
        if let Some(window) = window {
            window.blur(cx);
        }
    }
    if let Some(outcome) = outcome {
        screen.respond(approval_id, outcome, cx);
    }
    cx.notify();
}

impl QuestionHost for SessionScreen {
    const QUESTION_SIZE: f32 = 15.;

    fn flow(&self, _: &App) -> Option<QuestionFlow> {
        self.question.as_ref().map(|(_, flow)| flow.clone())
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
        update_flow(self, Some(window), change, cx);
    }
}

/// Answers the current question with the Other field's text.
pub fn submit_other(
    screen: &mut SessionScreen,
    window: &mut Window,
    cx: &mut Context<SessionScreen>,
) {
    update_flow(screen, Some(window), QuestionFlow::confirm, cx);
}

/// The agent's AskUserQuestion.
pub fn question_card(
    screen: &mut SessionScreen,
    window: &mut Window,
    cx: &mut Context<SessionScreen>,
) -> Option<AnyElement> {
    let heading = screen.flow(cx)?.position_heading();
    let parts = question_parts(screen, window, cx)?;
    let tabs_height = parts.tabs.as_ref().map_or(0., |_| 40.);
    let body = parts
        .body
        .max_h(body_height(screen, window, cx) - px(tabs_height))
        .into_any_element();
    let footer = div()
        .mx(px(-12.))
        .px(px(12.))
        .pt(px(4.))
        .border_t_1()
        .border_color(cx.palette().border)
        .child(parts.footer)
        .into_any_element();
    let content = parts.tabs.into_iter().chain([body, footer]).collect();
    Some(frame(screen, heading, content, cx))
}

/// The most a card may take of `available`, the height between the header's
/// inset and the keyboard or the home indicator: with the composer out of the
/// way, room for the question and three or four described options.
pub fn card_room(available: Pixels, typing: bool) -> Pixels {
    let room = if typing {
        available - px(64.)
    } else {
        available * 0.72
    };
    room.clamp(px(140.), px(600.))
}

/// What the question and its options may take of the card, with the
/// heading and the footer always in view.
fn body_height(screen: &SessionScreen, window: &Window, cx: &App) -> Pixels {
    let insets = window.insets();
    let shown = insets.effective();
    let available = window.viewport_size().height - shown.top - shown.bottom;
    let typing = insets.ime.bottom > px(0.)
        && screen
            .other_input
            .read(cx)
            .focus_handle()
            .is_focused(window);
    (card_room(available, typing) - px(124.)).max(px(96.))
}

/// A tool call's approval: its parameters, then a button per decision.
pub fn mcp_card(
    screen: &mut SessionScreen,
    approval_id: &str,
    prompt: &McpPrompt,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let message = asked(prompt.message.clone(), 15., cx).into_any_element();
    let options = div()
        .pb(px(4.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .children(prompt.options.iter().enumerate().map(|(n, decision)| {
            let decision = *decision;
            let approval_id = approval_id.to_owned();
            choice(
                SharedString::from(format!("mcp-option-{n}")),
                Choice {
                    detail: decision.detail(),
                    ..Choice::button(decision.title(), false)
                },
                cx,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.respond(approval_id.clone(), ApprovalResponse::Mcp(decision), cx)
            }))
        }))
        .into_any_element();
    let badge = sandbox_badge(prompt, cx)
        .map(|badge| div().px(px(4.)).flex().child(badge).into_any_element());
    let content = policy_line(prompt, cx)
        .map(|line| line.px(px(4.)).into_any_element())
        .into_iter()
        .chain(badge)
        .chain([message])
        .chain(tool_params(prompt, cx))
        .chain([options])
        .collect();
    frame(screen, prompt.header_label(), content, cx)
}

/// Picks option `n` of the current question, as a tap on its row does.
#[cfg(test)]
pub fn pick_for_tests(screen: &mut SessionScreen, n: usize, cx: &mut Context<SessionScreen>) {
    update_flow(screen, None, |flow| flow.pick(n), cx);
}
