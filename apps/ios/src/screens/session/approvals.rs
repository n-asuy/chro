//! The cards under the conversation that answer a waiting turn (desktop:
//! ask-user-questions.tsx, mcp-tool-approval.tsx): the agent's questions one at
//! a time, and a tool call's approval as one non-skippable choice.
use super::colors::alpha;
use super::question_flow::QuestionFlow;
use super::SessionScreen;
use crate::services::conversation::{ApprovalResponse, McpDecision, McpPrompt};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::icon;
use gpui::{
    div, prelude::*, px, AnyElement, Context, FontWeight, IntoElement, SharedString, Window,
};

/// `.qcard`: the frame both approvals share.
fn frame(
    disabled: bool,
    header: Vec<AnyElement>,
    content: Vec<AnyElement>,
    footer: Option<AnyElement>,
    cx: &Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    div()
        .w_full()
        .flex()
        .flex_col()
        .rounded(px(12.))
        .bg(p.bg)
        .border_1()
        .border_color(p.border)
        .when(disabled, |card| card.opacity(0.7))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .px(px(16.))
                .pt(px(14.))
                .pb(px(6.))
                .text_style(TextStyle::new(13.))
                .text_color(p.t300)
                .children(header),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .px(px(16.))
                .pb(px(8.))
                .children(content),
        )
        .children(footer)
        .into_any_element()
}

fn title(text: &str, cx: &Context<SessionScreen>) -> AnyElement {
    div()
        .text_style(TextStyle::new(16.).weight(600.).line_height(1.375))
        .text_color(cx.palette().fg)
        .child(text.to_owned())
        .into_any_element()
}

/// `.chip7`: the option's number; multi-select draws it in a box, filled when selected.
fn number_chip(
    number: usize,
    selected: bool,
    boxed: bool,
    cx: &Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    let color = if boxed && selected {
        p.bg
    } else if selected {
        p.fg
    } else {
        p.t300
    };
    div()
        .size(px(28.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .when(boxed && selected, |chip| chip.bg(p.fg))
                .when(boxed && !selected, |chip| {
                    chip.border_1().border_color(p.border)
                })
                .text_style(TextStyle::new(12.).weight(if selected { 600. } else { 500. }))
                .text_color(color)
                .child(number.to_string()),
        )
        .into_any_element()
}

/// `.opt`: an option row with its number chip.
#[allow(clippy::too_many_arguments)]
fn option_row(
    id: SharedString,
    label: &str,
    detail: Option<&str>,
    number: usize,
    selected: bool,
    muted: bool,
    multi_select: bool,
    on_click: impl Fn(&mut SessionScreen, &mut Window, &mut Context<SessionScreen>) + 'static,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.))
        .pl(px(12.))
        .pr(px(6.))
        .py(px(8.))
        .min_h(px(48.))
        .rounded(px(6.))
        .when(selected, |row| row.bg(p.bg80))
        .active(|s| s.bg(p.muted))
        .child({
            // The label and its detail run on as one text.
            let text = match detail {
                Some(detail) => format!("{label} {detail}"),
                None => label.to_owned(),
            };
            let label_range = 0..label.len();
            let detail_range = label.len()..text.len();
            div()
                .flex_1()
                .min_w_0()
                .text_style(TextStyle::new(15.).line_height(1.375))
                .text_color(p.t300)
                .child(gpui::StyledText::new(text).with_highlights([
                    (
                        label_range,
                        gpui::HighlightStyle {
                            color: Some(if muted { p.t300 } else { p.fg }),
                            font_weight: Some(FontWeight(if selected { 600. } else { 500. })),
                            ..Default::default()
                        },
                    ),
                    (
                        detail_range,
                        gpui::HighlightStyle {
                            color: Some(p.t300),
                            ..Default::default()
                        },
                    ),
                ]))
        })
        .child(number_chip(number, selected, multi_select, cx))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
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
    let index = flow.index();
    let outcome = change(flow);
    let approval_id = approval_id.clone();
    let other = flow.other_text().to_owned();
    if flow.index() != index {
        screen
            .other_input
            .update(cx, |input, cx| input.set_content(other, cx));
    }
    if let Some(outcome) = outcome {
        if let Some(window) = window {
            window.blur(cx);
        }
        screen.respond(approval_id, outcome, cx);
    }
    cx.notify();
}

/// Answers the current question with the Other field's text.
pub fn submit_other(
    screen: &mut SessionScreen,
    window: &mut Window,
    cx: &mut Context<SessionScreen>,
) {
    update_flow(screen, Some(window), QuestionFlow::submit_other, cx);
}

/// The agent's AskUserQuestion, one question at a time.
pub fn question_card(
    screen: &mut SessionScreen,
    _: &mut Window,
    cx: &mut Context<SessionScreen>,
) -> Option<AnyElement> {
    let p = cx.palette().clone();
    let (_, flow) = screen.question.as_ref()?;
    let flow = flow.clone();
    let question = flow.current().clone();
    let header: Vec<AnyElement> = flow
        .header_parts()
        .into_iter()
        .enumerate()
        .flat_map(|(n, part)| {
            let dot = (n > 0).then(|| {
                div()
                    .text_color(alpha(p.t300, 0.5))
                    .child("•")
                    .into_any_element()
            });
            dot.into_iter()
                .chain([div().child(part).into_any_element()])
        })
        .collect();
    let step = flow.index();
    let mut options: Vec<AnyElement> = question
        .options
        .iter()
        .enumerate()
        .map(|(n, option)| {
            option_row(
                SharedString::from(format!("question-{step}-option-{n}")),
                &option.label,
                (!option.description.is_empty()).then_some(option.description.as_str()),
                n + 1,
                flow.is_selected(n),
                false,
                question.multi_select,
                move |this, window, cx| update_flow(this, Some(window), |flow| flow.pick(n), cx),
                cx,
            )
        })
        .collect();
    let other_number = question.options.len() + 1;
    let trailing = if flow.shows_submit_arrow() {
        div()
            .id("question-other-submit")
            .size(px(44.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .size(px(20.))
                    .rounded(px(6.))
                    .bg(p.fg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("arrow-right", 14., p.bg)),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                update_flow(this, Some(window), QuestionFlow::submit_other, cx);
            }))
            .into_any_element()
    } else {
        number_chip(
            other_number,
            flow.is_other_selected(),
            question.multi_select,
            cx,
        )
    };
    let other_input = screen.other_input.clone();
    let other_focus = other_input.read(cx).focus_handle();
    let press_input = other_input.clone();
    options.push(
        div()
            .id("question-other-row")
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .pl(px(12.))
            .pr(px(6.))
            .py(px(8.))
            .min_h(px(48.))
            .rounded(px(6.))
            .when(flow.is_other_selected(), |row| row.bg(p.bg80))
            .child(crate::ui::long_press::long_press_target(
                move |window, cx| {
                    press_input.update(cx, |input, cx| input.open_edit_menu(window, cx));
                },
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_style(TextStyle::new(15.).weight(500.).line_height(1.375))
                    .child(other_input),
            )
            .child(trailing)
            .on_click(move |_, window, cx| {
                window.focus(&other_focus, cx);
                window.request_virtual_keyboard();
            })
            .into_any_element(),
    );
    let content = vec![
        title(&question.question, cx),
        div()
            .mx(px(-10.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(options)
            .into_any_element(),
    ];
    // Skip is always offered, so the footer always shows.
    let footer = Some({
        let ghost = |id: &'static str, label: &'static str, glyph: &'static str, leading: bool| {
            div()
                .id(id)
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .h(px(36.))
                .px(px(10.))
                .rounded(px(6.))
                .text_style(TextStyle::new(13.5))
                .text_color(p.t300)
                .active(|s| s.bg(p.pressed))
                .when(leading, |b| b.child(icon(glyph, 15., p.t300)))
                .child(label)
                .when(!leading, |b| b.child(icon(glyph, 15., p.t300)))
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .px(px(10.))
            .pb(px(8.))
            .when(flow.shows_back(), |footer| {
                footer.child(ghost("question-back", "Back", "arrow-left", true).on_click(
                    cx.listener(|this, _, window, cx| {
                        update_flow(
                            this,
                            Some(window),
                            |flow| {
                                flow.back();
                                None
                            },
                            cx,
                        )
                    }),
                ))
            })
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(4.))
                    .child(
                        ghost("question-skip", "Skip", "arrow-right", false).on_click(cx.listener(
                            |this, _, window, cx| {
                                update_flow(this, Some(window), QuestionFlow::skip, cx)
                            },
                        )),
                    )
                    .when(flow.shows_continue(), |buttons| {
                        let enabled = flow.can_continue();
                        buttons.child(
                            div()
                                .id("question-continue")
                                .min_h(px(36.))
                                .px(px(14.))
                                .py(px(6.))
                                .flex()
                                .items_center()
                                .rounded(px(6.))
                                .bg(if enabled { p.primary } else { p.disabled_fill })
                                .text_color(if enabled {
                                    p.primary_foreground
                                } else {
                                    p.disabled_foreground
                                })
                                .text_style(TextStyle::new(13.5).weight(500.))
                                .child(flow.continue_title())
                                .when(enabled, |b| {
                                    b.on_click(cx.listener(|this, _, window, cx| {
                                        update_flow(
                                            this,
                                            Some(window),
                                            QuestionFlow::continue_multi,
                                            cx,
                                        )
                                    }))
                                }),
                        )
                    }),
            )
            .into_any_element()
    });
    Some(frame(screen.is_responding, header, content, footer, cx))
}

/// A tool call's approval: the shared card as one non-skippable choice, with
/// the call's parameters as detail.
pub fn mcp_card(
    screen: &mut SessionScreen,
    approval_id: &str,
    prompt: &McpPrompt,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    let mut header = vec![div()
        .min_w_0()
        .whitespace_nowrap()
        .overflow_hidden()
        .text_ellipsis()
        .child(prompt.header_label())
        .into_any_element()];
    if prompt.is_outside_sandbox() {
        header.push(div().flex_1().min_w(px(8.)).into_any_element());
        header.push(
            div()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(4.))
                .border_1()
                .border_color(alpha(p.destructive, 0.35))
                .text_style(TextStyle::new(11.).weight(600.))
                .text_color(p.destructive)
                .child("OUTSIDE THE SANDBOX")
                .into_any_element(),
        );
    }
    let mut content = vec![title(&prompt.message, cx)];
    if !prompt.params.is_empty() {
        content.push(
            div()
                .mb(px(4.))
                .flex()
                .flex_col()
                .rounded(px(8.))
                .bg(alpha(p.muted, 0.3))
                .border_1()
                .border_color(p.border)
                .text_style(TextStyle::new(13.))
                .children(prompt.params.iter().enumerate().map(|(n, param)| {
                    let row = if param.is_multiline() {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(div().text_color(p.t300).child(param.label.clone()))
                            .child(
                                div()
                                    .id(SharedString::from(format!("mcp-param-{n}")))
                                    .max_h(px(160.))
                                    .overflow_y_scroll()
                                    .text_style(TextStyle::new(11.).mono())
                                    .text_color(p.fg)
                                    .child(param.value.clone()),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(10.))
                            .child(
                                div()
                                    .w(px(84.))
                                    .flex_none()
                                    .text_color(p.t300)
                                    .child(param.label.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(p.fg)
                                    .child(param.value.clone()),
                            )
                            .into_any_element()
                    };
                    div()
                        .when(n > 0, |d| d.border_t_1().border_color(p.border))
                        .px(px(10.))
                        .py(px(7.))
                        .child(row)
                }))
                .into_any_element(),
        );
    }
    let options = prompt
        .options
        .iter()
        .enumerate()
        .map(|(n, decision)| {
            let decision: McpDecision = *decision;
            let approval_id = approval_id.to_owned();
            option_row(
                SharedString::from(format!("mcp-option-{n}")),
                decision.title(),
                decision.detail(),
                n + 1,
                false,
                decision.is_muted(),
                false,
                move |this, _, cx| {
                    this.respond(approval_id.clone(), ApprovalResponse::Mcp(decision), cx)
                },
                cx,
            )
        })
        .collect::<Vec<_>>();
    content.push(
        div()
            .mx(px(-10.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(options)
            .into_any_element(),
    );
    frame(
        screen.is_responding,
        header,
        content,
        Some(div().h(px(6.)).into_any_element()),
        cx,
    )
}

/// Picks option `n` of the current question, as a tap on its row does.
#[cfg(test)]
pub fn pick_for_tests(screen: &mut SessionScreen, n: usize, cx: &mut Context<SessionScreen>) {
    update_flow(screen, None, |flow| flow.pick(n), cx);
}
