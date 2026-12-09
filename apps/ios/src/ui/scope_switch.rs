//! `.scope`: the two-option switch of the dock's panels (Changed / All files,
//! All changes / Uncommitted).
use super::elevation::hairline_shadow;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use gpui::{div, prelude::*, px, App, ElementId, IntoElement, SharedString, Window};
use std::rc::Rc;

pub struct ScopeOption<T> {
    pub value: T,
    pub title: SharedString,
}

/// The selected option sits on a raised surface; tapping another selects it.
pub fn scope_switch<T: Copy + PartialEq + 'static>(
    id: &'static str,
    selection: T,
    options: Vec<ScopeOption<T>>,
    on_select: impl Fn(T, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let p = cx.palette().clone();
    let on_select = Rc::new(on_select);
    div()
        .flex()
        .flex_row()
        .p(px(2.))
        .rounded(px(5.))
        .bg(p.bg80)
        .children(options.into_iter().enumerate().map(move |(index, option)| {
            let selected = option.value == selection;
            let on_select = on_select.clone();
            let value = option.value;
            div()
                .id(ElementId::from((id, index)))
                .px(px(10.))
                .py(px(6.))
                .rounded(px(4.))
                .text_style(TextStyle::new(13.))
                .text_color(if selected { p.fg } else { p.t300 })
                .when(selected, |o| o.bg(p.bg).shadow(hairline_shadow(cx)))
                .child(option.title)
                .on_click(move |_, window, cx| on_select(value, window, cx))
        }))
}
