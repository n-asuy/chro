use gpui::prelude::*;
use gpui::{div, px, AnyElement};

use crate::palette as p;

pub(in crate::shell) fn cli_status_meta_line(label: &'static str, value: String) -> AnyElement {
    let text = format!("{label}: {value}");
    let mut label_color = p::muted();
    label_color.a *= 0.7;
    let mut value_color = p::text();
    value_color.a *= 0.8;
    div()
        .truncate()
        .text_size(px(11.0))
        .text_color(value_color)
        .child(gpui::StyledText::new(text).with_highlights([(
            0..label.len() + 2,
            gpui::HighlightStyle {
                color: Some(label_color.into()),
                ..Default::default()
            },
        )]))
        .into_any_element()
}
