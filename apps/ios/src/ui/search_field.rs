//! `SheetSearchField` and the dock's search fields: a glyph, a one-line
//! input and a hairline frame that turns blue while focused.
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::text_input::TextInput;
use gpui::{div, prelude::*, px, App, Entity, IntoElement, MouseButton, Window};

/// A one-line input without its own frame, for the fields below.
pub fn bare_input(placeholder: &str, cx: &mut App) -> Entity<TextInput> {
    let input = TextInput::build(cx, placeholder.to_owned());
    input.update(cx, |input, _| input.set_bare(true));
    input
}

/// The framed field: glyph, input, and whatever trails it.
pub fn search_field(
    input: &Entity<TextInput>,
    icon_size: f32,
    trailing: Option<gpui::AnyElement>,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    let p = cx.palette();
    let focus = input.read(cx).focus_handle();
    let focused = focus.is_focused(window);
    let press_input = input.clone();
    let mut ring = p.primary;
    ring.a = 0.4;
    div()
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .min_h(px(44.))
        .px(px(10.))
        .rounded(px(4.))
        .border_1()
        .border_color(if focused { ring } else { p.border })
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            window.focus(&focus, cx);
            window.request_virtual_keyboard();
        })
        .child(super::long_press::long_press_target(move |window, cx| {
            press_input.update(cx, |input, cx| input.open_edit_menu(window, cx));
        }))
        .child(super::icon("search", icon_size, p.t300))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_style(TextStyle::new(14.))
                .child(input.clone()),
        )
        .children(trailing)
}
