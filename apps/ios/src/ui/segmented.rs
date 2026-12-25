//! `.seg`: the segmented control (Unified / Split, All / Images / Videos,
//! the dock's panels, All changes / Uncommitted). Segments share the width the
//! control is given.
use super::elevation::{control_fill, hairline_shadow};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use gpui::{div, prelude::*, px, App, ElementId, SharedString, Window};
use std::rc::Rc;

pub struct Segment<T> {
    pub value: T,
    pub title: SharedString,
}

impl<T> Segment<T> {
    pub fn new(value: T, title: impl Into<SharedString>) -> Self {
        Self {
            value,
            title: title.into(),
        }
    }
}

/// The selected segment sits on a raised surface; tapping another selects it.
pub fn segmented<T: Copy + PartialEq + 'static>(
    id: &'static str,
    selection: T,
    segments: Vec<Segment<T>>,
    on_select: impl Fn(T, &mut Window, &mut App) + 'static,
    cx: &App,
) -> gpui::Div {
    let p = cx.palette().clone();
    let on_select = Rc::new(on_select);
    div()
        .flex()
        .flex_row()
        .p(px(3.))
        .rounded(px(10.))
        .bg(control_fill(cx))
        .children(
            segments
                .into_iter()
                .enumerate()
                .map(move |(index, segment)| {
                    let selected = segment.value == selection;
                    let on_select = on_select.clone();
                    let value = segment.value;
                    div()
                        .id(ElementId::from((id, index)))
                        .flex_1()
                        .min_h(px(28.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(8.))
                        .whitespace_nowrap()
                        .text_style(TextStyle::new(13.).weight(550.))
                        .text_color(if selected { p.fg } else { p.t200 })
                        .when(selected, |s| s.bg(p.bg).shadow(hairline_shadow(cx)))
                        .child(segment.title)
                        .on_click(move |_, window, cx| on_select(value, window, cx))
                }),
        )
}
