//! Attachment cards shared by sent messages and composer references.

use super::*;

/// Comments a user pinned on a rendered page, as sent with a message. Each row
/// pairs the comment with the element it targets, which is what the agent acts
/// on and what the user needs to recognise the request later.
pub(super) fn page_annotations_card(
    page: &domain_rules::prompt_markup::PageAnnotations,
    heading: String,
) -> AnyElement {
    div()
        .w_full()
        .rounded(px(6.0))
        .border_1()
        .border_color(p::card_border())
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_center()
                .px(px(10.0))
                .py(px(6.0))
                .border_b_1()
                .border_color(p::card_border())
                .text_size(px(12.0))
                .text_color(p::muted())
                .child(div().min_w_0().truncate().child(heading)),
        )
        .children(page.notes.iter().enumerate().map(|(index, note)| {
            div()
                .flex()
                .items_start()
                .gap(px(8.0))
                .px(px(10.0))
                .py(px(6.0))
                .child(annotation_number(index))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(p::text())
                                .child(note.comment.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .font_family(p::MONO_FONT)
                                .text_size(px(11.0))
                                .text_color(p::muted())
                                .child(format!("{} · {}", note.element, note.selector)),
                        ),
                )
        }))
        .into_any_element()
}

/// The numbered dot shared by the annotation tray and the sent card.
pub(in crate::shell) fn annotation_number(index: usize) -> Div {
    div()
        .mt(px(2.0))
        .size(px(16.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(p::blue())
        .text_size(px(10.0))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(gpui::rgb(0xffffff))
        .child((index + 1).to_string())
}

/// The 40px square that leads an image reference pill.
pub(super) fn image_pill_slot() -> Div {
    div()
        .size(px(40.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .bg(p::pressed())
}

pub(super) fn missing_image_pill(label: String) -> AnyElement {
    image_reference_pill(
        image_pill_slot()
            .child(icon("image", 18.0, p::muted()))
            .into_any_element(),
        label,
        None,
    )
}

/// A compact reference to an image: thumbnail, name and format.
pub(super) fn image_reference_pill(
    thumbnail: AnyElement,
    label: String,
    format: Option<String>,
) -> AnyElement {
    div()
        .py(px(3.0))
        .child(
            div()
                .max_w(px(184.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .px(px(6.0))
                .py(px(4.0))
                .rounded(px(5.0))
                .border_1()
                .border_color(p::card_border())
                .bg(p::hover())
                .child(thumbnail)
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.0))
                                .text_color(p::muted())
                                .child(label),
                        )
                        .when_some(format, |column, format| {
                            column.child(
                                div()
                                    .truncate()
                                    .text_size(px(10.0))
                                    .text_color(p::muted())
                                    .child(format.to_ascii_uppercase()),
                            )
                        }),
                ),
        )
        .into_any_element()
}
