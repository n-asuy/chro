//! The bar that floats over a pushed screen's content: a round Back, the
//! title over a second line, and glass controls on the right. Content scrolls
//! under it and fades out behind it instead of ending at a rule.
use super::elevation::{glass, page_fade};
use super::{icon, Action};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use gpui::{
    div, prelude::*, px, AnyElement, App, ElementId, IntoElement, Pixels, SharedString, Stateful,
};

/// The bar's height; a screen's content starts under it.
pub const HEIGHT: f32 = 48.;
/// How far below the bar the page fades out.
pub const FADE: f32 = 24.;

/// A 40pt glass circle holding one glyph.
pub fn glass_circle(
    id: impl Into<ElementId>,
    glyph: &'static str,
    size: f32,
    cx: &App,
) -> Stateful<gpui::Div> {
    glass(div(), cx)
        .id(id)
        .flex_none()
        .size(px(40.))
        .rounded(px(20.))
        .flex()
        .items_center()
        .justify_center()
        .active(|s| s.opacity(0.6))
        .child(icon(glyph, size, cx.palette().fg))
}

/// A 40pt glass capsule; its children are `capsule_button`s.
pub fn glass_capsule(cx: &App) -> gpui::Div {
    glass(div(), cx)
        .flex_none()
        .h(px(40.))
        .rounded(px(20.))
        .px(px(4.))
        .flex()
        .flex_row()
        .items_center()
}

/// One glyph of a `glass_capsule`.
pub fn capsule_button(
    id: impl Into<ElementId>,
    glyph: &'static str,
    cx: &App,
) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .w(px(36.))
        .h(px(40.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .active(|s| s.opacity(0.5))
        .child(icon(glyph, 19., cx.palette().fg))
}

/// The title (15.5pt) over a smaller second line.
pub fn title_block(
    title: impl Into<SharedString>,
    subtitle: impl IntoElement,
    cx: &App,
) -> gpui::Div {
    let p = cx.palette();
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(1.))
        .child(
            div()
                .max_w_full()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_style(TextStyle::new(15.5).weight(650.).line_height(1.2))
                .text_color(p.fg)
                .child(title.into()),
        )
        .child(
            div()
                .max_w_full()
                .flex()
                .flex_row()
                .justify_center()
                .whitespace_nowrap()
                .text_style(TextStyle::new(12.).line_height(1.2))
                .text_color(p.t300)
                .child(subtitle),
        )
}

/// The bar: Back, `middle` and `trailing`, over the top of the screen.
pub fn floating_bar(
    id: impl Into<ElementId>,
    back: Action,
    middle: impl IntoElement,
    trailing: Option<AnyElement>,
    cx: &App,
) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .block_mouse_except_scroll()
        .h(px(HEIGHT))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.))
        .px(px(12.))
        .child(
            glass_circle("floating-back", "chevron-left-sw2_2", 22., cx)
                .on_click(move |_, window, cx| back(window, cx)),
        )
        .child(middle)
        .when_some(trailing, |bar, trailing| bar.child(trailing))
}

/// The page's colour behind a floating bar, `solid` tall, fading out over
/// what scrolls under it.
pub fn top_fade(solid: Pixels, cx: &App) -> impl IntoElement {
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .child(div().h(solid).bg(page_fade(1., 0.98, cx)))
        .child(div().h(px(FADE)).bg(page_fade(0.98, 0., cx)))
}
