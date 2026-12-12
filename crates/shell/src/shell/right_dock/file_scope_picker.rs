//! The scope control at the top of a session's Files panel: one button that
//! names what the tree shows (the run's changed files, or the whole
//! worktree) with the change totals beside it, and the menu that switches it.

use super::*;

impl ChroShell {
    /// Shows the run's changed files (`show_all == false`) or its whole
    /// worktree in the Files panel.
    pub(in crate::shell) fn set_file_tree_show_all(
        &mut self,
        run_id: backend_protocol::RunId,
        show_all: bool,
        cx: &mut Context<Self>,
    ) {
        self.file_tree_scope_menu = None;
        let scope = backend_protocol::WorkspaceScope::Run(run_id);
        if show_all {
            if self.file_tree_run_all.insert(run_id) {
                self.api.request_workspace_tree(scope, None, false);
            }
        } else if self.file_tree_run_all.remove(&run_id) {
            self.file_tree_changed_paths.remove(&run_id);
            self.sync_changed_file_trees(cx);
        }
        cx.notify();
    }

    pub(in crate::shell) fn close_file_tree_scope_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.file_tree_scope_menu.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    pub(in crate::shell) fn file_tree_scope_button(
        &self,
        run_id: backend_protocol::RunId,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let scope = backend_protocol::WorkspaceScope::Run(run_id);
        let show_all = self.file_tree_run_all.contains(&run_id);
        let menu_open = self.file_tree_scope_menu == Some(run_id);
        let summary = self.changed_file_trees.summary(scope);
        let button = div()
            .id("file-tree-scope")
            .min_w_0()
            .h(px(26.0))
            .flex()
            .items_center()
            .gap(px(5.0))
            .pl(px(8.0))
            .pr(px(6.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .text_size(px(12.5))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(p::text())
            .hover(|style| style.bg(p::hover()))
            .when(menu_open, |button| button.bg(p::hover()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |shell, _event: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    // The open menu already closed on this press.
                    if std::mem::take(&mut shell.file_tree_scope_press_dismissed) {
                        return;
                    }
                    shell.file_tree_scope_menu = (!menu_open).then_some(run_id);
                    if shell.tooltip.pressed() {
                        shell.notify_region(crate::shell::regions::Region::Tooltip, cx);
                    }
                    cx.notify();
                }),
            )
            .document_child(div().min_w_0().truncate().document_child(if show_all {
                self.text(T::WorktreeAllFiles)
            } else {
                self.text(T::WorktreeChangedFiles)
            }))
            .when(!show_all && summary.files > 0, |button| {
                button.document_child(
                    div()
                        .flex_none()
                        .text_size(px(11.5))
                        .font_weight(gpui::FontWeight::NORMAL)
                        .text_color(p::muted())
                        .document_child(summary.files.to_string()),
                )
            })
            .document_child(icon(
                if menu_open {
                    "chevron-up"
                } else {
                    "chevron-down"
                },
                13.0,
                p::muted(),
            ));
        let mut elements = vec![button.into_any_element()];
        if !show_all && (summary.additions > 0 || summary.deletions > 0) {
            elements.push(
                div()
                    .flex_none()
                    .flex()
                    .gap(px(4.0))
                    .ml(px(2.0))
                    .text_size(px(11.5))
                    .when(summary.additions > 0, |stat| {
                        stat.document_child(
                            div()
                                .text_color(p::added())
                                .document_child(format!("+{}", summary.additions)),
                        )
                    })
                    .when(summary.deletions > 0, |stat| {
                        stat.document_child(
                            div()
                                .text_color(p::deleted())
                                .document_child(format!("−{}", summary.deletions)),
                        )
                    })
                    .into_any_element(),
            );
        }
        elements
    }

    pub(in crate::shell) fn file_tree_scope_popover(
        &self,
        run_id: backend_protocol::RunId,
        top: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let show_all = self.file_tree_run_all.contains(&run_id);
        let files = self
            .changed_file_trees
            .summary(backend_protocol::WorkspaceScope::Run(run_id))
            .files;
        let option = |value: bool, title: &'static str, hint: String| {
            div()
                .id(if value {
                    "file-tree-scope-all"
                } else {
                    "file-tree-scope-changed"
                })
                .min_h(px(40.0))
                .flex()
                .items_center()
                .gap(px(9.0))
                .px(px(8.0))
                .py(px(5.0))
                .rounded(px(8.0))
                .cursor_pointer()
                .hover(|style| style.bg(p::hover()))
                .on_click(cx.listener(move |shell, event: &ClickEvent, _window, cx| {
                    if event.standard_click() {
                        cx.stop_propagation();
                        shell.set_file_tree_show_all(run_id, value, cx);
                    }
                }))
                .document_child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .document_child(
                            div()
                                .truncate()
                                .text_size(px(13.0))
                                .text_color(p::text())
                                .document_child(title),
                        )
                        .document_child(
                            div()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(p::muted())
                                .document_child(hint),
                        ),
                )
                .document_child(
                    div()
                        .flex_none()
                        .size(px(15.0))
                        .when(show_all == value, |slot| {
                            slot.document_child(icon("check", 15.0, p::text()))
                        }),
                )
        };
        div()
            .id("file-tree-scope-menu")
            .absolute()
            .top(px(top))
            .left(px(8.0))
            .w(px(236.0))
            .flex()
            .flex_col()
            .p(px(5.0))
            .occlude()
            .rounded(px(12.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .shadow_md()
            // A press anywhere else closes the menu. When that press lands on
            // the scope button, the button must not reopen it within the press.
            .on_mouse_down_out(cx.listener(|shell, event: &MouseDownEvent, _window, cx| {
                if event.button != MouseButton::Left || !shell.close_file_tree_scope_menu(cx) {
                    return;
                }
                shell.file_tree_scope_press_dismissed = true;
                let entity = cx.weak_entity();
                cx.defer(move |cx| {
                    let _ = entity.update(cx, |shell, _cx| {
                        shell.file_tree_scope_press_dismissed = false
                    });
                });
            }))
            .document_child(option(
                false,
                self.text(T::WorktreeChangedFiles),
                self.text(T::WorktreeChangedFilesHint)
                    .replace("{count}", &files.to_string()),
            ))
            .document_child(option(
                true,
                self.text(T::WorktreeAllFiles),
                self.text(T::WorktreeAllFilesHint).to_string(),
            ))
            .popup_motion(PopupSide::Bottom)
            .into_any_element()
    }
}
