//! What a waiting question and a tool approval are drawn with, wherever they
//! are answered: in the conversation, in the Inbox and in its answer sheet.
use super::{QuestionFlow, QuestionTab};
use crate::services::conversation::{time_left, ApprovalResponse, McpPrompt};
use crate::theme::{Appearance, Palette, TextStyle, TextStyled, Theme, ThemeExt};
use crate::ui::icon;
use crate::ui::long_press::long_press_target;
use crate::ui::text_input::TextInput;
use chrono::{DateTime, Utc};
use gpui::{
    div, prelude::*, px, rgb, AnyElement, App, Context, Div, ElementId, Entity, Hsla, IntoElement,
    Pixels, ScrollHandle, SharedString, Stateful, Task, Window,
};
use std::time::Duration;

/// iOS's tertiary fill, under buttons and chips on a card.
pub fn fill(cx: &App) -> Hsla {
    let mut color: Hsla = rgb(0x767680).into();
    color.a = match cx.global::<Theme>().appearance {
        Appearance::Light => 0.12,
        Appearance::Dark => 0.24,
    };
    color
}

fn emerald(cx: &App) -> Hsla {
    rgb(match cx.global::<Theme>().appearance {
        Appearance::Light => 0x059669,
        Appearance::Dark => 0x34D399,
    })
    .into()
}

/// The time left before an approval times out, kept current by itself.
#[derive(IntoElement)]
pub struct Countdown {
    timeout_at: DateTime<Utc>,
    color: Hsla,
}

impl Countdown {
    pub fn new(timeout_at: DateTime<Utc>, color: Hsla) -> Self {
        Self { timeout_at, color }
    }
}

/// Redraws the view around a countdown each time its minute changes.
struct MinuteTicker {
    _task: Task<()>,
}

impl MinuteTicker {
    fn new(timeout_at: DateTime<Utc>, cx: &mut Context<Self>) -> Self {
        Self {
            _task: cx.spawn(async move |this, cx| loop {
                let left = (timeout_at - Utc::now()).num_milliseconds();
                if left <= 0 {
                    return;
                }
                let until_change = Duration::from_millis(left as u64 % 60_000 + 50);
                cx.background_executor().timer(until_change).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }),
        }
    }
}

impl RenderOnce for Countdown {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let timeout_at = self.timeout_at;
        let key = format!("countdown-{}", timeout_at.timestamp_millis());
        window.use_keyed_state(ElementId::Name(key.into()), cx, |_, cx| {
            MinuteTicker::new(timeout_at, cx)
        });
        div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .text_style(TextStyle::new(12.5).weight(600.))
            .text_color(self.color)
            .child(icon("clock", 12., self.color))
            .child(time_left(timeout_at, Utc::now()))
    }
}

/// The control in front of a choice that is explained by a description.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// The choice reads as a button.
    None,
    Radio,
    Check,
}

/// One option of a question, or one decision on a tool call.
pub struct Choice<'a> {
    pub label: &'a str,
    pub recommended: bool,
    pub detail: Option<&'a str>,
    pub selected: bool,
    /// A stand-in for a free answer that is not given yet.
    pub placeholder: bool,
    pub mark: Mark,
}

impl<'a> Choice<'a> {
    pub fn button(label: &'a str, selected: bool) -> Self {
        Self {
            label,
            recommended: false,
            detail: None,
            selected,
            placeholder: false,
            mark: Mark::None,
        }
    }
}

fn mark(mark: Mark, selected: bool, p: &Palette) -> Option<AnyElement> {
    let shape = match mark {
        Mark::None => return None,
        Mark::Radio => px(9.),
        Mark::Check => px(5.),
    };
    Some(
        div()
            .size(px(18.))
            .mt(px(1.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(shape)
            .map(|d| match (mark, selected) {
                (_, false) => d.bg(p.bg).border(px(1.5)).border_color(p.t400),
                (Mark::Check, true) => {
                    d.bg(p.primary)
                        .child(icon("check-sw3", 12., p.primary_foreground))
                }
                (_, true) => d.bg(p.bg).border(px(5.5)).border_color(p.primary),
            })
            .into_any_element(),
    )
}

/// The box a choice sits in; the "Other" field shares it.
fn choice_box(id: impl Into<ElementId>, selected: bool, mark: Mark, cx: &App) -> Stateful<Div> {
    let p = cx.palette();
    let is_button = mark == Mark::None;
    let mut resting = fill(cx);
    if !is_button {
        resting.a *= 0.66;
    }
    div()
        .id(id)
        .w_full()
        .min_h(px(if is_button { 40. } else { 44. }))
        .px(px(if is_button { 10.5 } else { 12.5 }))
        .py(px(if is_button { 7.5 } else { 9.5 }))
        .flex()
        .flex_row()
        .gap(px(10.))
        .rounded(px(if is_button { 12. } else { 14. }))
        .border(px(1.5))
        .border_color(if selected {
            p.primary
        } else {
            gpui::transparent_black()
        })
        .bg(if selected {
            p.primary.opacity(0.12)
        } else {
            resting
        })
}

/// The recommended note beside an option label: a small neutral chip, so
/// it reads as a note on the option rather than as a status color.
fn recommended_chip(cx: &App) -> Div {
    div()
        .flex_none()
        .h(px(18.))
        .px(px(6.))
        .flex()
        .items_center()
        .rounded(px(5.))
        .bg(fill(cx))
        .text_style(TextStyle::new(11.).weight(500.).line_height(1.2))
        .text_color(cx.palette().t300)
        .whitespace_nowrap()
        .debug_selector(|| "choice-recommended".into())
        .child("Recommended")
}

/// A choice as a full-width button, or as a row with its control and description.
pub fn choice(id: impl Into<ElementId>, choice: Choice, cx: &App) -> Stateful<Div> {
    let p = cx.palette();
    let is_button = choice.mark == Mark::None;
    let label_color = match choice {
        Choice {
            placeholder: true, ..
        } => p.t300,
        Choice { selected: true, .. } if is_button => p.primary,
        _ => p.fg,
    };
    choice_box(id, choice.selected, choice.mark, cx)
        .when(choice.detail.is_none(), |row| row.items_center())
        .active(|s| s.opacity(0.7))
        .children(mark(choice.mark, choice.selected, p))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_x(px(6.))
                        .gap_y(px(2.))
                        .child(
                            div()
                                .max_w_full()
                                .text_style(match (is_button, choice.placeholder) {
                                    (true, true) => TextStyle::new(14.).line_height(1.35),
                                    (true, false) => {
                                        TextStyle::new(14.).weight(500.).line_height(1.35)
                                    }
                                    (false, _) => {
                                        TextStyle::new(14.5).weight(600.).line_height(1.4)
                                    }
                                })
                                .text_color(label_color)
                                .debug_selector(|| "choice-label".into())
                                .child(choice.label.to_owned()),
                        )
                        .when(choice.recommended, |line| line.child(recommended_chip(cx))),
                )
                .when_some(choice.detail, |column, detail| {
                    column.child(
                        div()
                            .text_style(TextStyle::new(12.5).line_height(1.5))
                            .text_color(p.t300)
                            .debug_selector(|| "choice-detail".into())
                            .child(detail.to_owned()),
                    )
                }),
        )
}

/// A pill button: filled for the row's main action, tonal beside it.
pub fn pill_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    filled: bool,
    enabled: bool,
    cx: &App,
) -> Stateful<Div> {
    let p = cx.palette();
    let (background, foreground) = match (filled, enabled) {
        (_, false) => (p.disabled_fill, p.disabled_foreground),
        (true, true) => (p.fg, p.bg),
        (false, true) => (fill(cx), p.fg),
    };
    div()
        .id(id)
        .h(px(38.))
        .px(px(18.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(19.))
        .bg(background)
        .text_style(TextStyle::new(14.).weight(600.))
        .text_color(foreground)
        .when(enabled, |button| button.active(|s| s.opacity(0.7)))
        .child(label.into())
}

/// A tool call's parameters: a label column, long values in a monospaced block.
pub fn tool_params(prompt: &McpPrompt, cx: &App) -> Option<AnyElement> {
    let p = cx.palette();
    (!prompt.params.is_empty()).then(|| {
        div()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .bg(p.muted.opacity(0.3))
            .border_1()
            .border_color(p.border)
            .text_style(TextStyle::new(13.))
            .children(prompt.params.iter().enumerate().map(|(n, param)| {
                let label = div().text_color(p.t300).child(param.label.clone());
                let value = div().text_color(p.fg).child(param.value.clone());
                div()
                    .when(n > 0, |d| d.border_t_1().border_color(p.border))
                    .px(px(10.))
                    .py(px(7.))
                    .flex()
                    .map(|row| {
                        if param.is_multiline() {
                            row.flex_col().gap(px(2.)).child(label).child(
                                value
                                    .id(SharedString::from(format!("tool-param-{n}")))
                                    .max_h(px(160.))
                                    .overflow_y_scroll()
                                    .text_style(TextStyle::new(11.).mono()),
                            )
                        } else {
                            row.flex_row()
                                .gap(px(10.))
                                .child(label.w(px(84.)).flex_none())
                                .child(value.flex_1().min_w_0())
                        }
                    })
            }))
            .into_any_element()
    })
}

/// "Outside the sandbox", on a tool call that asks to leave it.
pub fn sandbox_badge(prompt: &McpPrompt, cx: &App) -> Option<AnyElement> {
    let p = cx.palette();
    prompt.is_outside_sandbox().then(|| {
        div()
            .flex_none()
            .px(px(6.))
            .py(px(1.))
            .rounded(px(4.))
            .border_1()
            .border_color(p.destructive.opacity(0.35))
            .text_style(TextStyle::new(11.).weight(600.))
            .text_color(p.destructive)
            .child("OUTSIDE THE SANDBOX")
            .into_any_element()
    })
}

/// A view that holds a question's steps and its "Other" field.
pub trait QuestionHost: Sized + 'static {
    /// The question's text size.
    const QUESTION_SIZE: f32;

    fn flow(&self, cx: &App) -> Option<QuestionFlow>;

    fn other_input(&self) -> Entity<TextInput>;

    /// Applies a step; the last answer responds.
    fn step(
        &mut self,
        change: impl FnOnce(&mut QuestionFlow) -> Option<ApprovalResponse>,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
}

/// Puts the free text of the question now shown into the "Other" field.
pub fn sync_other_input(input: &Entity<TextInput>, flow: &QuestionFlow, cx: &mut App) {
    if input.read(cx).content() != flow.other_text() {
        let text = flow.other_text().to_owned();
        input.update(cx, |input, cx| input.set_content(text, cx));
    }
}

/// The pieces of the question now shown; the host lays them out.
pub struct QuestionParts {
    pub tabs: Option<AnyElement>,
    /// The question and its options, scrolling; the host bounds its height.
    pub body: Stateful<Div>,
    pub footer: AnyElement,
}

/// Where the body is scrolled, and what it was last moved for.
#[derive(Default)]
struct BodyScroll {
    handle: ScrollHandle,
    step: usize,
    keyboard: Pixels,
}

/// The body's scroll position: another question starts at its top, and the
/// "Other" field, the last row, stays above the keyboard that rises for it.
fn body_scroll(
    step: usize,
    input: &Entity<TextInput>,
    window: &mut Window,
    cx: &mut App,
) -> ScrollHandle {
    let typing = input.read(cx).focus_handle().is_focused(window);
    let keyboard = if typing {
        window.insets().ime.bottom
    } else {
        Pixels::ZERO
    };
    let scroll = window.use_keyed_state("question-body-scroll", cx, |_, _| BodyScroll::default());
    scroll.update(cx, |scroll, _| {
        if std::mem::replace(&mut scroll.step, step) != step {
            scroll.handle.set_offset(Default::default());
        }
        if std::mem::replace(&mut scroll.keyboard, keyboard) != keyboard && keyboard > Pixels::ZERO
        {
            scroll.handle.scroll_to_bottom();
        }
        scroll.handle.clone()
    })
}

pub fn question_parts<H: QuestionHost>(
    host: &H,
    window: &mut Window,
    cx: &mut Context<H>,
) -> Option<QuestionParts> {
    let flow = host.flow(cx)?;
    let input = host.other_input();
    input.update(cx, |input, cx| input.set_placeholder("Other…", cx));
    let scroll = body_scroll(flow.index(), &input, window, cx);
    let body = div()
        .id("question-body")
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .child(asked(flow.current().question.clone(), H::QUESTION_SIZE, cx))
        .child(options(&flow, input, cx));
    Some(QuestionParts {
        tabs: tabs(&flow, window, cx),
        body,
        footer: footer(&flow, cx),
    })
}

/// What is asked, above its answers.
pub fn asked(text: String, size: f32, cx: &App) -> impl IntoElement {
    div()
        .px(px(4.))
        .pb(px(12.))
        .text_style(TextStyle::new(size).weight(600.).line_height(1.55))
        .text_color(cx.palette().fg)
        .child(text)
}

/// Where the tab strip is scrolled, and the tab it was last brought to.
#[derive(Default)]
struct TabScroll {
    handle: ScrollHandle,
    revealed: Option<usize>,
}

fn tabs<H: QuestionHost>(
    flow: &QuestionFlow,
    window: &mut Window,
    cx: &mut Context<H>,
) -> Option<AnyElement> {
    let tabs = flow.tabs();
    if tabs.is_empty() {
        return None;
    }
    let current = flow.index();
    let scroll = window.use_keyed_state("question-tab-scroll", cx, |_, _| TabScroll::default());
    let handle = scroll.update(cx, |scroll, _| {
        if scroll.revealed.replace(current) != Some(current) {
            scroll.handle.scroll_to_item(current);
        }
        scroll.handle.clone()
    });
    let p = cx.palette().clone();
    let (fill, emerald) = (fill(cx), emerald(cx));
    let chip = |n: usize, tab: QuestionTab| {
        let color = match (tab.is_current, tab.is_answered) {
            (true, _) => p.bg,
            (false, true) => emerald,
            (false, false) => p.t200,
        };
        div()
            .id(("question-tab", n))
            .h(px(30.))
            .px(px(11.))
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.))
            .rounded(px(15.))
            .bg(if tab.is_current { p.fg } else { fill })
            .text_style(TextStyle::new(12.5).weight(600.))
            .text_color(color)
            .whitespace_nowrap()
            .when(tab.is_answered, |chip| {
                chip.child(icon("check", 13., color))
            })
            .child(tab.label)
    };
    Some(
        div()
            .id("question-tabs")
            .w_full()
            .flex()
            .flex_row()
            .gap(px(6.))
            .overflow_x_scroll()
            .track_scroll(&handle)
            .children(tabs.into_iter().enumerate().map(|(n, tab)| {
                chip(n, tab).on_click(cx.listener(move |host, _, window, cx| {
                    host.step(
                        |flow| {
                            flow.open(n);
                            None
                        },
                        window,
                        cx,
                    )
                }))
            }))
            .into_any_element(),
    )
}

fn options<H: QuestionHost>(
    flow: &QuestionFlow,
    input: Entity<TextInput>,
    cx: &mut Context<H>,
) -> AnyElement {
    let question = flow.current();
    let mark = match (flow.is_plain(), question.multi_select) {
        (true, _) => Mark::None,
        (false, false) => Mark::Radio,
        (false, true) => Mark::Check,
    };
    let step = flow.index();
    div()
        .flex()
        .flex_col()
        .gap(px(if mark == Mark::None { 6. } else { 8. }))
        .children(question.options.iter().enumerate().map(|(n, option)| {
            let (label, recommended) = option.shown();
            choice(
                SharedString::from(format!("question-{step}-option-{n}")),
                Choice {
                    label,
                    recommended,
                    detail: (!option.description.is_empty()).then_some(&option.description),
                    selected: flow.is_selected(n),
                    placeholder: false,
                    mark,
                },
                cx,
            )
            .on_click(
                cx.listener(move |host, _, window, cx| host.step(|flow| flow.pick(n), window, cx)),
            )
        }))
        .child(other_row(flow, input, mark, cx))
        .into_any_element()
}

/// The free answer: the whole row focuses the field, the arrow submits it.
fn other_row<H: QuestionHost>(
    flow: &QuestionFlow,
    input: Entity<TextInput>,
    row_mark: Mark,
    cx: &mut Context<H>,
) -> AnyElement {
    let p = cx.palette().clone();
    let focus = input.read(cx).focus_handle();
    let pressed = input.clone();
    let selected = flow.is_other_selected();
    choice_box("question-other-row", selected, row_mark, cx)
        .relative()
        .items_center()
        .child(long_press_target(move |window, cx| {
            pressed.update(cx, |input, cx| input.open_edit_menu(window, cx));
        }))
        .children(mark(row_mark, selected, &p))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_style(TextStyle::new(14.5).line_height(1.375))
                .child(input),
        )
        .child(
            div()
                .size(px(24.))
                .flex_none()
                .when(flow.shows_submit_arrow(), |slot| {
                    slot.child(
                        div()
                            .id("question-other-submit")
                            .size(px(24.))
                            .rounded(px(12.))
                            .bg(p.fg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon("arrow-up", 15., p.bg))
                            .on_click(cx.listener(|host, _, window, cx| {
                                cx.stop_propagation();
                                host.step(QuestionFlow::confirm, window, cx);
                            })),
                    )
                }),
        )
        .on_click(move |_, window, cx| {
            window.focus(&focus, cx);
            window.request_virtual_keyboard();
        })
        .into_any_element()
}

fn footer<H: QuestionHost>(flow: &QuestionFlow, cx: &mut Context<H>) -> AnyElement {
    let p = cx.palette().clone();
    let ghost = |id: &'static str| {
        div()
            .id(id)
            .h(px(44.))
            .px(px(14.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.))
            .rounded(px(8.))
            .text_style(TextStyle::new(15.).weight(550.))
            .text_color(p.t200)
            .active(|s| s.bg(p.pressed))
    };
    let enabled = flow.can_confirm();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .when(flow.shows_back(), |footer| {
            footer.child(
                ghost("question-back")
                    .child(icon("arrow-left", 16., p.t200))
                    .child("Back")
                    .on_click(cx.listener(|host, _, window, cx| {
                        host.step(
                            |flow| {
                                flow.back();
                                None
                            },
                            window,
                            cx,
                        )
                    })),
            )
        })
        .child(div().flex_1())
        .child(
            ghost("question-skip")
                .child("Skip")
                .child(icon("arrow-right", 16., p.t200))
                .on_click(
                    cx.listener(|host, _, window, cx| host.step(QuestionFlow::skip, window, cx)),
                ),
        )
        .when(flow.shows_confirm(), |footer| {
            footer.child(
                pill_button("question-confirm", flow.confirm_title(), true, enabled, cx).when(
                    enabled,
                    |button| {
                        button.on_click(cx.listener(|host, _, window, cx| {
                            host.step(QuestionFlow::confirm, window, cx)
                        }))
                    },
                ),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{size, Bounds};

    struct LongChoice;

    impl Render for LongChoice {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().w(px(393.)).px(px(16.)).child(
                choice(
                    "long-choice",
                    Choice {
                        label: "LobeHub / mcpservers.org / mcp.so / Smithery / Glama にも登録を進める",
                        recommended: true,
                        detail: Some("既存の公開リポジトリと同じ MCP レジストリ被リンク導線を作り、あわせて日次の参照元統計ページも追加する"),
                        selected: false,
                        placeholder: false,
                        mark: Mark::Radio,
                    },
                    cx,
                )
                .debug_selector(|| "choice-row".into()),
            )
        }
    }

    fn contains(outer: Bounds<Pixels>, inner: Bounds<Pixels>) -> bool {
        inner.left() >= outer.left()
            && inner.right() <= outer.right()
            && inner.top() >= outer.top()
            && inner.bottom() <= outer.bottom()
    }

    #[gpui::test]
    fn a_long_recommended_choice_wraps_inside_its_row(cx: &mut gpui::TestAppContext) {
        cx.update(crate::theme::Theme::install_for_tests);
        let window = cx.open_window(size(px(393.), px(852.)), |_, _| LongChoice);
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        let row = cx.debug_bounds("choice-row").unwrap();
        let label = cx.debug_bounds("choice-label").unwrap();
        let chip = cx.debug_bounds("choice-recommended").unwrap();
        let detail = cx.debug_bounds("choice-detail").unwrap();
        assert_eq!(row.size.width, px(361.));
        for (name, part) in [("label", label), ("chip", chip), ("detail", detail)] {
            assert!(contains(row, part), "{name} {part:?} stays inside {row:?}");
        }
        let line = px(14.5 * 1.4);
        assert!(label.size.height >= line * 2., "the label wraps: {label:?}");
        assert!(
            detail.size.height > px(12.5 * 1.5),
            "the detail wraps: {detail:?}"
        );
        assert_eq!(chip.size.height, px(18.), "the chip stays a small tag");
        assert!(chip.top() >= label.top(), "the chip follows the label");
    }
}
