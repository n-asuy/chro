//! The session's queue above the composer: messages wait here while a turn
//! runs and start on their own, in list order, when the session is idle. A
//! person can drag one to another place, rewrite its text, send it now
//! (stopping the running turn), or withdraw it.

use gpui::Stateful;

use super::super::*;
use crate::services::{SessionQueueAction, SessionQueueCommand, SessionQueueCommandResult};
use crate::session_queue::{
    move_queue_item, pending_queue_order, queued_message_preview, rewrite_queued_text,
    split_queued_message,
};

/// What the shell remembers about a queue command until its result arrives.
pub(in crate::shell) enum PendingQueueCommand {
    /// The composer's message; a refusal puts it back in the composer.
    Composed(PromptRestoration),
    Edit {
        item_id: Uuid,
    },
    Reorder {
        task_id: TaskId,
    },
    SendNow {
        item_id: Uuid,
    },
}

/// A queued message being rewritten in place.
pub(in crate::shell) struct QueuedMessageEditor {
    pub(in crate::shell) task_id: TaskId,
    pub(in crate::shell) input: Entity<PromptInput>,
    pub(in crate::shell) saving: bool,
}

#[derive(Default)]
pub(in crate::shell) struct SessionQueueUi {
    commands: HashMap<Uuid, (TabId, PendingQueueCommand)>,
    /// Orders just dropped, shown at once while the server applies them.
    dropped_orders: HashMap<TaskId, Vec<Uuid>>,
    editors: HashMap<Uuid, QueuedMessageEditor>,
    sending_now: HashSet<Uuid>,
    grip_focus: RefCell<HashMap<Uuid, FocusHandle>>,
    /// Where the row in flight came from: it lands above a row when it comes
    /// from below and below a row when it comes from above.
    drag_source_index: Rc<Cell<Option<usize>>>,
}

/// The floating row that follows the pointer during a queue drag.
#[derive(Clone)]
pub(in crate::shell) struct QueueRowDrag {
    item_id: Uuid,
    label: String,
    position: Point<Pixels>,
}

impl Render for QueueRowDrag {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .pl(self.position.x + px(12.0))
            .pt(self.position.y - px(8.0))
            .child(
                div()
                    .max_w(px(320.0))
                    .h(px(28.0))
                    .flex()
                    .items_center()
                    .px(px(9.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .shadow_sm()
                    .text_size(px(12.0))
                    .text_color(p::text())
                    .child(div().min_w_0().truncate().child(self.label.clone())),
            )
    }
}

/// A row's small icon action.
fn queue_row_action(id: String, tooltip: String, cx: &Context<ChroShell>) -> Stateful<Div> {
    div()
        .id(SharedString::from(id))
        .flex_none()
        .size(px(22.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .cursor_pointer()
        .text_color(p::muted())
        .hover(|style| style.bg(p::pressed()).text_color(p::text()))
        .tooltip_text(cx, tooltip, ui_core::MOTION.tooltip_dense_delay)
}

impl ChroShell {
    pub(in crate::shell) fn request_session_queue_command(
        &mut self,
        task_id: TaskId,
        tab_id: TabId,
        action: SessionQueueAction,
        pending: PendingQueueCommand,
    ) {
        let id = Uuid::new_v4();
        self.session_state
            .session_queue_ui
            .commands
            .insert(id, (tab_id, pending));
        self.api.request_session_queue_command(SessionQueueCommand {
            id,
            task_id,
            action,
        });
    }

    pub(in crate::shell) fn apply_session_queue_result(
        &mut self,
        result: SessionQueueCommandResult,
        cx: &mut Context<Self>,
    ) {
        let ui = &mut self.session_state.session_queue_ui;
        let Some((tab_id, pending)) = ui.commands.remove(&result.id) else {
            return;
        };
        let succeeded = result.error.is_none();
        let mut restoration = None;
        match pending {
            PendingQueueCommand::Composed(composed) => restoration = Some(composed),
            PendingQueueCommand::Edit { item_id } => {
                if succeeded {
                    ui.editors.remove(&item_id);
                } else if let Some(editor) = ui.editors.get_mut(&item_id) {
                    // A failed save keeps the editor open with the text as typed.
                    editor.saving = false;
                }
            }
            PendingQueueCommand::Reorder { task_id } => {
                if !succeeded {
                    ui.dropped_orders.remove(&task_id);
                }
            }
            PendingQueueCommand::SendNow { item_id } => {
                ui.sending_now.remove(&item_id);
            }
        }
        if let Some(error) = result.error {
            self.restore_failed_prompt(tab_id, restoration, error, cx);
        }
        cx.notify();
    }

    /// Drops what no longer applies: an order the stream confirmed or that the
    /// queue changed under, and any row that started or was withdrawn.
    pub(in crate::shell) fn prune_session_queue_ui(&mut self) {
        let api = self.api.clone();
        let ui = &mut self.session_state.session_queue_ui;
        ui.dropped_orders.retain(|task_id, order| {
            pending_queue_order(&queue_item_ids(&api.session_queue(*task_id)), Some(order))
                .is_some()
        });
        ui.editors.retain(|item_id, editor| {
            api.session_queue(editor.task_id)
                .iter()
                .any(|item| item.id == *item_id)
        });
    }

    /// The queue as it should read: the stream's order, or a dropped order the
    /// stream has not caught up with.
    fn displayed_session_queue(&self, task_id: TaskId) -> Vec<backend_protocol::SessionQueueItem> {
        let mut items = self.api.session_queue(task_id);
        let dropped = self
            .session_state
            .session_queue_ui
            .dropped_orders
            .get(&task_id);
        let streamed = queue_item_ids(&items);
        if let Some(order) = pending_queue_order(&streamed, dropped.map(Vec::as_slice)) {
            items.sort_by_key(|item| order.iter().position(|id| *id == item.id));
        }
        items
    }

    fn move_queued_message(&mut self, tab_id: TabId, task_id: TaskId, from: Uuid, to: Uuid) {
        let ids = queue_item_ids(&self.displayed_session_queue(task_id));
        let Some(next) = move_queue_item(&ids, from, to) else {
            return;
        };
        self.session_state
            .session_queue_ui
            .dropped_orders
            .insert(task_id, next.clone());
        self.request_session_queue_command(
            task_id,
            tab_id,
            SessionQueueAction::Reorder { item_ids: next },
            PendingQueueCommand::Reorder { task_id },
        );
    }

    fn send_queued_message_now(&mut self, tab_id: TabId, task_id: TaskId, item_id: Uuid) {
        if !self
            .session_state
            .session_queue_ui
            .sending_now
            .insert(item_id)
        {
            return;
        }
        self.request_session_queue_command(
            task_id,
            tab_id,
            SessionQueueAction::SendNow { item_id },
            PendingQueueCommand::SendNow { item_id },
        );
    }

    fn begin_queued_message_edit(
        &mut self,
        tab_id: TabId,
        task_id: TaskId,
        item_id: Uuid,
        prompt: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = PromptInput::build(cx, "");
        let shell = cx.entity();
        let submit_shell = shell.clone();
        input.update(cx, |input, cx| {
            input.set_content(split_queued_message(prompt).1.to_string(), cx);
            input.set_max_height(108.0, cx);
            input.set_on_popup_key(move |key, _text, _window, cx| {
                if key != "escape" {
                    return false;
                }
                shell.update(cx, |shell, cx| {
                    shell.cancel_queued_message_edit(item_id, cx);
                });
                true
            });
            // The composer's own submit chord saves, so a bare Return stays a
            // newline and the Return that confirms an IME conversion never does.
            input.set_on_submit(move |text, _window, cx| {
                let text = text.to_string();
                submit_shell.update(cx, |shell, cx| {
                    shell.save_queued_message_edit(tab_id, item_id, &text, cx);
                });
            });
        });
        input.read(cx).focus_handle().focus(window, cx);
        self.session_state.session_queue_ui.editors.insert(
            item_id,
            QueuedMessageEditor {
                task_id,
                input,
                saving: false,
            },
        );
        cx.notify();
    }

    fn cancel_queued_message_edit(&mut self, item_id: Uuid, cx: &mut Context<Self>) {
        self.session_state.session_queue_ui.editors.remove(&item_id);
        cx.notify();
    }

    fn save_queued_message_edit(
        &mut self,
        tab_id: TabId,
        item_id: Uuid,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        let ui = &self.session_state.session_queue_ui;
        let Some(editor) = ui.editors.get(&item_id).filter(|editor| !editor.saving) else {
            return;
        };
        let task_id = editor.task_id;
        let items = self.api.session_queue(task_id);
        let Some(item) = items.iter().find(|item| item.id == item_id) else {
            return;
        };
        let text = text.trim();
        let (prefix, original) = split_queued_message(&item.prompt);
        if text.is_empty() && prefix.is_empty() {
            return;
        }
        if text == original.trim() {
            self.cancel_queued_message_edit(item_id, cx);
            return;
        }
        let prompt = rewrite_queued_text(&item.prompt, text);
        if let Some(editor) = self
            .session_state
            .session_queue_ui
            .editors
            .get_mut(&item_id)
        {
            editor.saving = true;
        }
        self.request_session_queue_command(
            task_id,
            tab_id,
            SessionQueueAction::Edit { item_id, prompt },
            PendingQueueCommand::Edit { item_id },
        );
        cx.notify();
    }

    fn queued_message_summary(prompt: &str) -> Vec<AnyElement> {
        let preview = queued_message_preview(prompt);
        let counts = [
            ("image", preview.images),
            ("link", preview.references),
            ("book-open", preview.skills),
        ];
        std::iter::once(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_color(p::text())
                .child(preview.text)
                .into_any_element(),
        )
        .chain(
            counts
                .into_iter()
                .filter(|(_, count)| *count > 0)
                .map(|(name, count)| {
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(2.0))
                        .text_color(p::muted())
                        .child(icon(name, 12.0, p::muted()))
                        .child(count.to_string())
                        .into_any_element()
                }),
        )
        .collect()
    }

    fn queued_message_editor_row(
        &self,
        tab_id: TabId,
        item_id: Uuid,
        editor: &QueuedMessageEditor,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let save_input = editor.input.clone();
        let save_shell = cx.entity();
        let cancel_shell = save_shell.clone();
        vec![
            input_chrome(&editor.input, cx)
                .min_w_0()
                .flex_1()
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(p::card_border())
                .bg(p::card_bg())
                .text_size(px(12.0))
                .child(editor.input.clone())
                .into_any_element(),
            queue_row_action(
                format!("session-queue-save-{item_id}"),
                self.text(T::QueueEditSaveLabel).to_string(),
                cx,
            )
            .when(editor.saving, |action| action.cursor_default())
            .on_click(move |event: &ClickEvent, _window, cx| {
                if event.standard_click() {
                    cx.stop_propagation();
                    let text = save_input.read(cx).content().to_string();
                    save_shell.update(cx, |shell, cx| {
                        shell.save_queued_message_edit(tab_id, item_id, &text, cx);
                    });
                }
            })
            .child(if editor.saving {
                crate::icons::spinner(14.0, p::muted()).into_any_element()
            } else {
                icon("check", 14.0, p::muted()).into_any_element()
            })
            .into_any_element(),
            queue_row_action(
                format!("session-queue-cancel-{item_id}"),
                self.text(T::QueueEditCancelLabel).to_string(),
                cx,
            )
            .on_click(move |event: &ClickEvent, _window, cx| {
                if event.standard_click() {
                    cx.stop_propagation();
                    cancel_shell.update(cx, |shell, cx| {
                        shell.cancel_queued_message_edit(item_id, cx);
                    });
                }
            })
            .child(icon("x", 14.0, p::muted()))
            .into_any_element(),
        ]
    }

    fn queued_message_row_actions(
        &self,
        tab_id: TabId,
        task_id: TaskId,
        item: &backend_protocol::SessionQueueItem,
        group: SharedString,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let item_id = item.id;
        let prompt = item.prompt.clone();
        let sending = self
            .session_state
            .session_queue_ui
            .sending_now
            .contains(&item_id);
        let edit_shell = cx.entity();
        let send_shell = edit_shell.clone();
        let withdraw_shell = edit_shell.clone();
        vec![
            div()
                .flex_none()
                .flex()
                .items_center()
                .opacity(0.0)
                .group_hover(group, |style| style.opacity(1.0))
                .child(
                    queue_row_action(
                        format!("session-queue-edit-{item_id}"),
                        self.text(T::QueueEditLabel).to_string(),
                        cx,
                    )
                    .on_click(move |event: &ClickEvent, window, cx| {
                        if event.standard_click() {
                            cx.stop_propagation();
                            edit_shell.update(cx, |shell, cx| {
                                shell.begin_queued_message_edit(
                                    tab_id, task_id, item_id, &prompt, window, cx,
                                );
                            });
                        }
                    })
                    .child(icon("pencil", 14.0, p::muted())),
                )
                .child(
                    queue_row_action(
                        format!("session-queue-send-now-{item_id}"),
                        format!(
                            "{}: {}",
                            self.text(T::QueueSendNowAria),
                            self.text(T::QueueSendNowHint)
                        ),
                        cx,
                    )
                    .on_click(move |event: &ClickEvent, _window, cx| {
                        if event.standard_click() {
                            cx.stop_propagation();
                            send_shell.update(cx, |shell, cx| {
                                shell.send_queued_message_now(tab_id, task_id, item_id);
                                cx.notify();
                            });
                        }
                    })
                    .child(if sending {
                        crate::icons::spinner(14.0, p::muted()).into_any_element()
                    } else {
                        icon("send-horizontal", 14.0, p::muted()).into_any_element()
                    }),
                )
                .into_any_element(),
            queue_row_action(
                format!("session-queue-withdraw-{item_id}"),
                self.text(T::QueueRemoveAria).to_string(),
                cx,
            )
            .on_click(move |event: &ClickEvent, _window, cx| {
                if event.standard_click() {
                    cx.stop_propagation();
                    withdraw_shell.update(cx, |shell, _cx| {
                        shell.api.request_queue_withdrawal(task_id, item_id);
                    });
                }
            })
            .child(icon("x", 14.0, p::muted()))
            .into_any_element(),
        ]
    }

    fn queued_message_row(
        &self,
        tab_id: TabId,
        task_id: TaskId,
        index: usize,
        item: &backend_protocol::SessionQueueItem,
        ids: &[Uuid],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let item_id = item.id;
        let group = SharedString::from(format!("session-queue-item-{item_id}"));
        let ui = &self.session_state.session_queue_ui;
        let editor = ui.editors.get(&item_id);
        let editing = editor.is_some();
        let drag_source = ui.drag_source_index.clone();
        let lands_above = drag_source.get().is_some_and(|source| source > index);
        let drag = QueueRowDrag {
            item_id,
            label: queued_message_preview(&item.prompt).text,
            position: Point::default(),
        };
        let focus = ui
            .grip_focus
            .borrow_mut()
            .entry(item_id)
            .or_insert_with(|| cx.focus_handle())
            .clone();
        let above = index
            .checked_sub(1)
            .and_then(|index| ids.get(index))
            .copied();
        let below = ids.get(index + 1).copied();
        let key_shell = cx.entity();
        let drop_shell = key_shell.clone();
        let grip = div()
            .id(SharedString::from(format!("session-queue-grip-{item_id}")))
            .track_focus(&focus)
            .flex_none()
            .h(px(24.0))
            .w(px(16.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .when(editing, |grip| grip.opacity(0.0))
            .when(!editing, |grip| {
                grip.cursor_grab()
                    .tooltip_text(
                        cx,
                        self.text(T::QueueDragLabel).to_string(),
                        ui_core::MOTION.tooltip_dense_delay,
                    )
                    .on_key_down(move |event: &KeyDownEvent, window, cx| {
                        let target = match event.keystroke.key.as_str() {
                            "up" => above,
                            "down" => below,
                            _ => return,
                        };
                        window.prevent_default();
                        cx.stop_propagation();
                        if let Some(target) = target {
                            key_shell.update(cx, |shell, cx| {
                                shell.move_queued_message(tab_id, task_id, item_id, target);
                                cx.notify();
                            });
                        }
                    })
                    .on_drag(drag, move |drag: &QueueRowDrag, position, window, cx| {
                        drag_source.set(Some(index));
                        window.refresh();
                        let mut preview = drag.clone();
                        preview.position = position;
                        cx.new(|_| preview)
                    })
            })
            .child(icon("grip-vertical", 14.0, p::muted()));
        let body = match editor {
            Some(editor) => self.queued_message_editor_row(tab_id, item_id, editor, cx),
            None => {
                let mut summary = Self::queued_message_summary(&item.prompt);
                summary.extend(self.queued_message_row_actions(
                    tab_id,
                    task_id,
                    item,
                    group.clone(),
                    cx,
                ));
                summary
            }
        };
        let drop_edge = div()
            .absolute()
            .left(px(8.0))
            .right(px(8.0))
            .h(px(2.0))
            .rounded(px(1.0))
            .map(|edge| {
                if lands_above {
                    edge.top_0()
                } else {
                    edge.bottom_0()
                }
            })
            .group_drag_over::<QueueRowDrag>(group.clone(), |style| style.bg(p::blue()));
        div()
            .id(SharedString::from(format!("session-queue-row-{item_id}")))
            .group(group)
            .relative()
            .min_h(px(32.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .pl(px(4.0))
            .pr(px(8.0))
            .py(px(4.0))
            .text_size(px(12.0))
            .hover(|style| style.bg(p::hover()))
            .on_drop(move |drag: &QueueRowDrag, _window, cx| {
                let from = drag.item_id;
                drop_shell.update(cx, |shell, cx| {
                    shell
                        .session_state
                        .session_queue_ui
                        .drag_source_index
                        .set(None);
                    shell.move_queued_message(tab_id, task_id, from, item_id);
                    cx.notify();
                });
            })
            .child(grip)
            .children(body)
            .child(drop_edge)
            .into_any_element()
    }

    pub(in crate::shell) fn session_queue_list(
        &self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let task_id = self.task_id_for_tab(tab_id)?;
        let items = self.displayed_session_queue(task_id);
        if items.is_empty() {
            return None;
        }
        let ids = queue_item_ids(&items);
        let label = self.text_with(T::QueueItemsLabel, &[("count", &items.len().to_string())]);
        let rows = items
            .iter()
            .enumerate()
            .map(|(index, item)| self.queued_message_row(tab_id, task_id, index, item, &ids, cx))
            .collect::<Vec<_>>();
        Some(
            div()
                .id(SharedString::from(format!("session-queue-{tab_id}")))
                .mb(px(8.0))
                .rounded(px(12.0))
                .border_1()
                .border_color(p::card_border())
                .bg(p::primary_alpha(0.025))
                .child(
                    div()
                        .h(px(32.0))
                        .flex()
                        .items_center()
                        .px(px(12.0))
                        .text_size(px(12.0))
                        .text_color(p::muted())
                        .child(label),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("session-queue-rows-{tab_id}")))
                        .max_h(px(192.0))
                        .overflow_y_scroll()
                        .py(px(2.0))
                        .border_t_1()
                        .border_color(p::card_border())
                        .children(rows),
                )
                .into_any_element(),
        )
    }
}

fn queue_item_ids(items: &[backend_protocol::SessionQueueItem]) -> Vec<Uuid> {
    items.iter().map(|item| item.id).collect()
}
