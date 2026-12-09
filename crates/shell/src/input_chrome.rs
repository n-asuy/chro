//! A field has one chrome owner: the app container. Inputs only edit text.

use fluid_ui::TextInput;
use gpui::prelude::*;
use gpui::{div, px, App, Div, ElementId, Entity, Focusable, SharedString, Stateful};

use crate::palette as p;

/// All single-line inputs are bare, including those rebuilt after locale changes.
pub fn build_text_input(cx: &mut App, placeholder: impl Into<SharedString>) -> Entity<TextInput> {
    let input = TextInput::build(cx, placeholder);
    input.update(cx, |input, _cx| input.set_bare(true));
    input
}

/// Track the editor's existing focus handle, without adding a tab stop or
/// changing key routing. The chrome owner paints the sole inset focus stroke.
pub fn input_chrome<T: Focusable + 'static>(input: &Entity<T>, cx: &App) -> Stateful<Div> {
    div()
        .id(("input-chrome", input.entity_id()))
        .track_focus(&input.read(cx).focus_handle(cx))
        .focus(p::focus_ring_style)
}

/// The round control that ends a composer row (send, stop, queue). The
/// caller paints its fill and glyph; a disabled one dims and drops the
/// pointer feedback.
pub fn composer_action(id: impl Into<ElementId>, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(30.0))
        .rounded_full()
        .when(!enabled, |button| button.opacity(0.45).cursor_not_allowed())
        .when(enabled, |button| {
            button
                .cursor_pointer()
                .hover(|style| style.opacity(0.86))
                .active(|style| style.opacity(0.72))
        })
}

/// A search row that heads a dialog or menu: the surface exists only while the
/// input holds focus and the caret already marks it, so a ring would just
/// outline the surface's own top edge. Tracks focus so clicks on the padding
/// still land in the input.
pub fn search_header<T: Focusable + 'static>(input: &Entity<T>, cx: &App) -> Stateful<Div> {
    div()
        .id(("search-header", input.entity_id()))
        .track_focus(&input.read(cx).focus_handle(cx))
}

/// Ordinary standalone field. Composite fields use `input_chrome` directly
/// and supply their own size, radius, background, icons, and padding.
pub fn text_field(input: Entity<TextInput>, cx: &App) -> Stateful<Div> {
    input_chrome(&input, cx)
        .w_full()
        .h(px(32.0))
        .flex()
        .items_center()
        .px(px(10.0))
        .rounded(px(6.0))
        .bg(p::card_bg())
        .border_1()
        .border_color(p::card_border())
        .child(input)
}
