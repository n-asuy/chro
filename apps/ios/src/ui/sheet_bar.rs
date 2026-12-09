//! `SheetHeader` with a back chevron and a renamed Done (Cancel), for sheets
//! that lead back to the one they came from; and the menu's separator.
use super::{icon, text};
use crate::theme::{TextStyled, ThemeExt};
use gpui::{div, prelude::*, px, App, ClickEvent, IntoElement, SharedString, Window};

type Handler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// The title row: an optional back chevron, the title, and Done (or `done_title`).
pub fn sheet_bar(
    title: impl Into<SharedString>,
    on_back: Option<Handler>,
    done_title: &'static str,
    on_done: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let p = cx.palette();
    let has_back = on_back.is_some();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .min_h(px(48.))
        .pl(px(if has_back { 4. } else { 14. }))
        .pr(px(8.))
        .pt(px(2.))
        .pb(px(6.))
        .when_some(on_back, |bar, back| {
            bar.child(
                div()
                    .id("sheet-back")
                    .size(px(44.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("chevron-left-sw2_2", 22., p.primary))
                    .on_click(move |event, window, cx| back(event, window, cx)),
            )
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_style(text::SHEET_TITLE)
                .text_color(p.fg)
                .child(title.into()),
        )
        .child(
            div()
                .id("sheet-done")
                .min_h(px(44.))
                .px(px(10.))
                .flex()
                .items_center()
                .text_style(text::DONE)
                .text_color(p.primary)
                .active(|s| s.opacity(0.6))
                .on_click(on_done)
                .child(done_title),
        )
}

/// A back handler for `sheet_bar`.
pub fn back(handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Option<Handler> {
    Some(Box::new(handler))
}

/// `MenuSeparator`: a 1pt muted rule between menu groups.
pub fn menu_separator(cx: &App) -> impl IntoElement {
    div()
        .py(px(4.))
        .child(div().h(px(1.)).bg(cx.palette().muted))
}
