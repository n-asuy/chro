use ::workspace::PaletteItem;
use gpui::prelude::*;
use gpui::{div, px, AnyElement};

use crate::icons::icon;
use crate::palette as p;
use crate::services::{TaskPreview, TaskPreviewState};
use crate::shell::text_util::truncate_utf16_with_ellipsis;

impl crate::shell::ChroShell {
    pub(in crate::shell) fn command_palette_preview(
        &self,
        item: Option<PaletteItem>,
        preview: Option<TaskPreview>,
        run_hint: &'static str,
        open_hint: &'static str,
        no_selection: &'static str,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let aside = div()
            .w(px(480.0))
            .flex_none()
            .h_full()
            .border_l_1()
            .border_color(p::card_border());
        let content = match item {
            Some(PaletteItem::Command(command)) => aside
                .flex()
                .items_center()
                .justify_center()
                .p(px(24.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(12.0))
                        .child(icon("pencil", 24.0, p::muted()))
                        .children(crate::tab_shortcuts::palette_selection(&command.id).map(
                            |selection| {
                                div()
                                    .text_size(px(12.0))
                                    .text_color(p::muted())
                                    .child(crate::tab_shortcuts::shortcut_hint(selection))
                            },
                        ))
                        .child(
                            div()
                                .text_size(px(14.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(command.label),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(p::muted())
                                .child(run_hint),
                        ),
                )
                .into_any_element(),
            Some(PaletteItem::Project(project)) => aside
                .flex()
                .items_center()
                .justify_center()
                .p(px(24.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(12.0))
                        .child(icon("folder", 24.0, p::muted()))
                        .child(
                            div()
                                .max_w(px(380.0))
                                .text_center()
                                .text_size(px(14.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(project.name),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(p::muted())
                                .child(open_hint),
                        ),
                )
                .into_any_element(),
            Some(PaletteItem::Session(session)) => {
                let body = match preview.map(|preview| preview.state) {
                    None | Some(TaskPreviewState::Loading) => div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .text_color(p::muted())
                        .child(crate::icons::spinner(14.0, p::muted()))
                        .child(self.text(crate::settings_policy::session_preview_copy(
                            crate::settings_policy::PreviewCopyState::Loading,
                        )))
                        .into_any_element(),
                    Some(TaskPreviewState::Failed) => {
                        preview_message(self.text(crate::settings_policy::session_preview_copy(
                            crate::settings_policy::PreviewCopyState::Failed,
                        )))
                    }
                    Some(TaskPreviewState::Ready(content))
                        if content.exchange.user.is_none()
                            && content.exchange.assistant.is_none() =>
                    {
                        preview_message(self.text(crate::settings_policy::session_preview_copy(
                            crate::settings_policy::PreviewCopyState::Empty,
                        )))
                    }
                    Some(TaskPreviewState::Ready(content)) => {
                        let tab_id = workspace::TabId(uuid::Uuid::from_u128(0x70616c65747465));
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .when_some(content.exchange.user, |body, user| {
                                let entry = backend_protocol::DisplayEntry {
                                    key: format!("palette-preview-{}", session.id),
                                    run_id: backend_protocol::RunId::from_uuid(uuid::Uuid::nil()),
                                    source_index: 0,
                                    kind: backend_protocol::DisplayEntryKind::Normalized(Box::new(
                                        backend_protocol::NormalizedEntry {
                                            timestamp: None,
                                            entry_type:
                                                backend_protocol::NormalizedEntryType::UserMessage,
                                            content: user,
                                            metadata: None,
                                        },
                                    ))
                                    .into(),
                                    wire: serde_json::Value::Null.into(),
                                };
                                body.child(self.rich_user_message(tab_id, &entry, cx))
                            })
                            .when_some(content.exchange.assistant, |body, assistant| {
                                let source = truncate_preview(&assistant);
                                let reply = match session.id.parse::<backend_protocol::TaskId>() {
                                    Ok(task_id) => {
                                        self.markdown_body_for_task(tab_id, task_id, &source, cx)
                                    }
                                    Err(_) => self.markdown_body(tab_id, &source, cx),
                                };
                                body.child(reply)
                            })
                            .into_any_element()
                    }
                };
                aside
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_none()
                            .border_b_1()
                            .border_color(p::card_border())
                            .px(px(20.0))
                            .pb(px(16.0))
                            .pt(px(20.0))
                            .when_some(session.project_name, |header, project| {
                                header.child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.5))
                                        .text_color(p::muted())
                                        .child(project),
                                )
                            })
                            .child(
                                div()
                                    .mt(px(4.0))
                                    .text_size(px(18.0))
                                    .line_height(px(24.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(session.title),
                            ),
                    )
                    .child(
                        div()
                            .id("command-palette-preview-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px(px(20.0))
                            .py(px(16.0))
                            .text_size(px(12.0))
                            .line_height(px(19.0))
                            .child(body),
                    )
                    .into_any_element()
            }
            None => aside
                .flex()
                .items_center()
                .justify_center()
                .p(px(24.0))
                .child(
                    div()
                        .text_center()
                        .text_size(px(12.0))
                        .text_color(p::muted())
                        .child(no_selection),
                )
                .into_any_element(),
        };
        div()
            .w(px(480.0))
            .h_full()
            .flex_none()
            .child(content)
            .into_any_element()
    }
}

pub(in crate::shell) fn preview_message(message: &'static str) -> AnyElement {
    div()
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .px(px(24.0))
        .text_center()
        .text_size(px(12.0))
        .text_color(p::muted())
        .child(message)
        .into_any_element()
}

pub(in crate::shell) fn truncate_preview(text: &str) -> String {
    truncate_utf16_with_ellipsis(text, 2_000)
}
