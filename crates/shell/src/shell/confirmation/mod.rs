//! Confirmation dialogs and destructive-action routing.

use super::*;

impl ChroShell {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn blocking_confirmation_dialog(
        &self,
        backdrop_id: &'static str,
        dialog_id: &'static str,
        width: f32,
        title: impl Into<SharedString>,
        explanation: impl Into<SharedString>,
        body: Option<AnyElement>,
        cancel_id: &'static str,
        confirm_id: &'static str,
        confirm_label: &'static str,
        on_confirm: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.blocking_confirmation_dialog_ready(
            backdrop_id,
            dialog_id,
            width,
            title,
            explanation,
            body,
            cancel_id,
            confirm_id,
            confirm_label,
            true,
            on_confirm,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn blocking_confirmation_dialog_ready(
        &self,
        backdrop_id: &'static str,
        dialog_id: &'static str,
        width: f32,
        title: impl Into<SharedString>,
        explanation: impl Into<SharedString>,
        body: Option<AnyElement>,
        cancel_id: &'static str,
        confirm_id: &'static str,
        confirm_label: &'static str,
        confirm_enabled: bool,
        on_confirm: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(backdrop_id)
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .backdrop_motion(p::backdrop())
            .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                shell.dismiss_blocking_confirmation(cx);
            }))
            .child(
                self.laid_out_for(
                    vec!["overlay.confirmation".into()],
                    div()
                        .id(dialog_id)
                        .w(px(width))
                        .max_w_full()
                        .p(px(18.0))
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .rounded(px(10.0))
                        .border_1()
                        .border_color(p::card_border())
                        .bg(p::card_bg())
                        .shadow_md()
                        .on_click(|_event, _window, cx| cx.stop_propagation())
                        .child(
                            div()
                                .text_size(px(15.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(title.into()),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .line_height(px(18.0))
                                .text_color(p::muted())
                                .child(explanation.into()),
                        )
                        .when_some(body, |dialog, body| dialog.child(body))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(8.0))
                                .child(dialog_button(
                                    cancel_id,
                                    self.text(T::CancelButtonLabel),
                                    false,
                                    self.confirmation_focus == ConfirmationButton::Cancel,
                                    cx.surface_listener(|shell, _event, _window, cx| {
                                        shell.dismiss_blocking_confirmation(cx);
                                    }),
                                ))
                                .child(
                                    div()
                                        .when(!confirm_enabled, |button| {
                                            button.opacity(0.4).cursor_not_allowed()
                                        })
                                        .child(dialog_button(
                                            confirm_id,
                                            confirm_label,
                                            true,
                                            self.confirmation_focus == ConfirmationButton::Confirm,
                                            move |event, window, cx| {
                                                if confirm_enabled {
                                                    on_confirm(event, window, cx);
                                                }
                                            },
                                        )),
                                ),
                        )
                        .dialog_content_motion(),
                ),
            )
            .into_any_element()
    }

    pub(super) fn destructive_confirmation(
        &self,
        pending: PendingDestructiveAction,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = pending.title();
        let explanation = pending.explanation();
        let confirm_label = pending.confirm_label(self.locale());
        let targets = pending.targets();
        let remaining = targets.len().saturating_sub(6);
        let target_rows = targets
            .into_iter()
            .take(6)
            .enumerate()
            .map(|(index, target)| {
                div()
                    .id(("destructive-target", index))
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(5.0))
                    .bg(p::hover())
                    .font_family(p::MONO_FONT)
                    .text_size(px(10.5))
                    .text_color(p::text())
                    .child(target)
            });
        let confirmed = pending.clone();

        let body = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .children(target_rows)
            .when(remaining > 0, |list| {
                list.child(
                    div()
                        .px(px(8.0))
                        .pt(px(2.0))
                        .text_size(px(10.5))
                        .text_color(p::muted())
                        .child(format!("and {remaining} more…")),
                )
            })
            .into_any_element();
        self.blocking_confirmation_dialog(
            "destructive-confirmation-backdrop",
            "destructive-confirmation",
            430.0,
            title,
            explanation,
            Some(body),
            "destructive-cancel",
            "destructive-confirm",
            confirm_label,
            cx.surface_listener(move |shell, _event, _window, cx| {
                if shell
                    .pending_destructive_action
                    .as_ref()
                    .is_some_and(|current| current.targets() == confirmed.targets())
                {
                    shell.activate_blocking_confirmation(cx);
                }
            }),
            cx,
        )
    }

    pub(super) fn file_delete_confirmation(
        &self,
        pending: PendingFileDelete,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let paths = pending.relative_paths.clone();
        let count = paths.len();
        let title = if count == 1 {
            self.text(T::FileDeleteTitleOne)
                .replace("{name}", &paths[0])
        } else {
            self.text(T::FileDeleteTitleMany)
                .replace("{count}", &count.to_string())
        };
        let description = if count == 1 {
            self.text(T::FileDeleteDescriptionOne).to_string()
        } else {
            self.text(T::FileDeleteDescriptionMany).to_string()
        };
        self.blocking_confirmation_dialog(
            "file-delete-confirmation-backdrop",
            "file-delete-confirmation",
            390.0,
            title,
            description,
            None,
            "file-delete-cancel",
            "file-delete-confirm",
            self.text(T::DeleteButton),
            cx.surface_listener(move |shell, _event, _window, cx| {
                if shell.pending_file_delete.as_ref().is_some_and(|current| {
                    current.project_id == pending.project_id && current.relative_paths == paths
                }) {
                    shell.activate_blocking_confirmation(cx);
                }
            }),
            cx,
        )
    }

    pub(super) fn file_move_dialog(
        &self,
        pending: PendingFileMove,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let destinations = self.file_move_destinations(&pending, cx);
        let effective_target = if destinations
            .iter()
            .any(|(path, _, _)| path == &pending.target_parent)
        {
            pending.target_parent.clone()
        } else {
            destinations
                .first()
                .map(|(path, _, _)| path.clone())
                .unwrap_or_default()
        };
        let rows = destinations
            .into_iter()
            .enumerate()
            .map(|(index, (path, label, depth))| {
                let selected = path == effective_target;
                let select_path = path.clone();
                div()
                    .id(("file-move-destination", index))
                    .min_h(px(32.0))
                    .pl(px(8.0 + depth as f32 * 14.0))
                    .pr(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .when(selected, |row| {
                        row.bg(p::primary_alpha(0.1)).text_color(p::text())
                    })
                    .hover(|style| style.bg(p::hover()).text_color(p::text()))
                    .on_click(
                        cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                            if event.standard_click() {
                                shell.select_file_move_destination(select_path.clone(), cx);
                            }
                        }),
                    )
                    .child(icon("folder", 14.0, p::muted()))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(12.0))
                            .child(label),
                    )
                    .when(depth > 0, |row| {
                        row.child(
                            div()
                                .max_w(px(180.0))
                                .truncate()
                                .text_size(px(10.0))
                                .text_color(p::muted())
                                .child(path),
                        )
                    })
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let count = pending.relative_paths.len();
        div()
            .id("file-move-dialog-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .backdrop_motion(p::backdrop())
            .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                shell.dismiss_file_move(cx);
            }))
            .child(
                div()
                    .id("file-move-dialog")
                    .w(px(480.0))
                    .max_w_full()
                    .max_h(px(560.0))
                    .p(px(18.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .shadow_md()
                    .on_click(|_event, _window, cx| cx.stop_propagation())
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(
                                self.text(T::MoveItemsDialogTitle)
                                    .replace("{count}", &count.to_string()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(18.0))
                            .text_color(p::muted())
                            .child(self.text(T::MoveItemsDialogDescription)),
                    )
                    .child(
                        input_chrome(&pending.search_input, cx)
                            .h(px(34.0))
                            .px(px(8.0))
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(p::card_border())
                            .bg(p::hover())
                            .child(icon("search", 13.0, p::muted()))
                            .child(div().flex_1().min_w_0().child(pending.search_input)),
                    )
                    .child(
                        div()
                            .id("file-move-destinations")
                            .min_h(px(120.0))
                            .max_h(px(320.0))
                            .overflow_y_scroll()
                            .p(px(4.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(p::card_border())
                            .bg(p::hover())
                            .when(rows.is_empty(), |list| {
                                list.child(
                                    div()
                                        .h(px(110.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(11.5))
                                        .text_color(p::muted())
                                        .child(self.text(T::MoveItemsNoFolders)),
                                )
                            })
                            .children(rows),
                    )
                    .when_some(pending.error, |dialog, error| {
                        dialog.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(p::error_text())
                                .child(error),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.0))
                            .child(dialog_button(
                                "file-move-cancel",
                                self.text(T::CancelButtonLabel),
                                false,
                                false,
                                cx.surface_listener(|shell, _event, _window, cx| {
                                    shell.dismiss_file_move(cx);
                                }),
                            ))
                            .child(recovery_button(
                                "file-move-confirm",
                                self.text(T::MoveItemsAction),
                                true,
                                cx.surface_listener(|shell, _event, _window, cx| {
                                    shell.confirm_file_move(cx);
                                }),
                            )),
                    )
                    .dialog_content_motion(),
            )
            .into_any_element()
    }
}
