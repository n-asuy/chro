//! The waiting messages above the prompt (desktop: session-queue-list.tsx):
//! each can be edited, sent now (stopping the running turn), removed, or
//! dragged by its grip to another place in the queue.
use super::colors::alpha;
use super::SessionScreen;
use crate::services::conversation::{QueuedPrompt, SessionConversation};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::icon;
use crate::ui::text_area::TextArea;
use domain_rules::queue::{
    move_queue_item, queued_message_preview, rewrite_queued_text, split_queued_message,
};
use gpui::{div, prelude::*, px, AnyElement, Context, Entity, IntoElement, SharedString, Window};

/// A queued message being rewritten.
pub struct QueueEdit {
    pub id: String,
    pub field: Entity<TextArea>,
}

/// `{count} in queue`
pub fn headline(count: usize) -> String {
    format!("{count} in queue")
}

/// Maximum height of the scrollable queue rows when the software keyboard is closed (~3.4 rows).
pub const QUEUE_MAX_HEIGHT: f32 = 152.;
/// Maximum height of the scrollable queue rows while the software keyboard is open (~2.1 rows).
pub const QUEUE_MAX_HEIGHT_IME: f32 = 96.;

pub fn queue_rows_max_height(ime_open: bool) -> f32 {
    if ime_open {
        QUEUE_MAX_HEIGHT_IME
    } else {
        QUEUE_MAX_HEIGHT
    }
}

/// The row a dragged queue item is dropped on.
#[derive(Clone)]
struct DraggedItem {
    id: String,
    text: String,
}

impl Render for DraggedItem {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette();
        div()
            .w(px(280.))
            .h(px(40.))
            .px(px(12.))
            .flex()
            .items_center()
            .rounded(px(6.))
            .bg(p.bg)
            .border_1()
            .border_color(p.border)
            .shadow(crate::ui::elevation::raised_shadow(cx))
            .text_style(TextStyle::new(13.5))
            .text_color(p.fg)
            .child(
                div()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(self.text.clone()),
            )
    }
}

/// What sits at the top of the composer card: the worktree-cleaned notice and the queue.
pub fn composer_header(
    screen: &SessionScreen,
    shown: &SessionConversation,
    ime_open: bool,
    cx: &mut Context<SessionScreen>,
) -> Option<AnyElement> {
    let cleaned = screen.worktree_deleted(cx);
    if !cleaned && shown.queue.is_empty() {
        return None;
    }
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .when(cleaned, |header| {
                header.child(super::notices::cleaned_workspace(cx))
            })
            .when(!shown.queue.is_empty(), |header| {
                header.child(queue_list(screen, shown, ime_open, cx))
            })
            .into_any_element(),
    )
}

/// `.queue`: the waiting messages, collapsible and capped in height so a large
/// queue never pushes the conversation or the composer off screen.
pub fn queue_list(
    screen: &SessionScreen,
    shown: &SessionConversation,
    ime_open: bool,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    let queue = &shown.queue;
    let collapsed = screen.memory.queue_collapsed && screen.queue_edit.is_none();
    let next_preview = collapsed
        .then(|| {
            queue
                .first()
                .map(|item| queued_message_preview(&item.prompt).text)
        })
        .flatten()
        .filter(|text| !text.is_empty());
    let order: Vec<String> = queue.iter().map(|q| q.id.clone()).collect();
    div()
        .id("session-queue")
        .mt(px(-4.))
        .flex()
        .flex_col()
        .rounded(px(12.))
        .bg(alpha(p.muted, 0.3))
        .border_1()
        .border_color(alpha(p.border, 0.8))
        .overflow_hidden()
        .child(
            div()
                .id("session-queue-toggle")
                .min_h(px(36.))
                .px(px(12.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .text_style(TextStyle::new(13.).weight(500.))
                .text_color(p.t300)
                .active(|s| s.bg(alpha(p.pressed, 0.5)))
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_queue_collapsed(cx);
                }))
                .child(icon(
                    if collapsed {
                        "chevron-right"
                    } else {
                        "chevron-down"
                    },
                    14.,
                    p.t300,
                ))
                .child(div().flex_none().child(headline(queue.len())))
                .when_some(next_preview, |bar, preview| {
                    bar.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .ml(px(4.))
                            .text_right()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_style(TextStyle::new(12.5))
                            .text_color(alpha(p.t300, 0.75))
                            .child(preview),
                    )
                }),
        )
        .when(!collapsed, |container| {
            container
                .child(div().h(px(1.)).bg(alpha(p.border, 0.7)))
                .child(
                    div()
                        .id("session-queue-rows")
                        .max_h(px(queue_rows_max_height(ime_open)))
                        .overflow_y_scroll()
                        .py(px(2.))
                        .flex()
                        .flex_col()
                        .children(
                            queue
                                .iter()
                                .enumerate()
                                .map(|(index, item)| row(screen, item, index, &order, cx)),
                        ),
                )
        })
        .into_any_element()
}

fn action(
    id: SharedString,
    glyph: &'static str,
    cx: &Context<SessionScreen>,
) -> gpui::Stateful<gpui::Div> {
    let p = cx.palette();
    div()
        .id(id)
        .size(px(44.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .active(|s| s.bg(p.pressed))
        .child(icon(glyph, 15., p.t300))
}

fn row(
    screen: &SessionScreen,
    item: &QueuedPrompt,
    index: usize,
    order: &[String],
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    let id = item.id.clone();
    if let Some(edit) = screen.queue_edit.as_ref().filter(|e| e.id == item.id) {
        return div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .py(px(2.))
            .child(
                div()
                    .id(SharedString::from(format!("queue-edit-{id}")))
                    .flex_1()
                    .min_w_0()
                    .ml(px(6.))
                    .px(px(8.))
                    .py(px(6.))
                    .max_h(px(6. * 13.5 * 1.4 + 12.))
                    .overflow_y_scroll()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(alpha(p.primary, 0.6))
                    .text_style(TextStyle::new(13.5))
                    .text_color(p.fg)
                    .child(edit.field.clone()),
            )
            .child(
                action(SharedString::from(format!("queue-save-{id}")), "check", cx)
                    .on_click(cx.listener(|this, _, _, cx| this.save_queue_edit(cx))),
            )
            .child(
                action(SharedString::from(format!("queue-cancel-{id}")), "x", cx).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.queue_edit = None;
                        cx.notify();
                    }),
                ),
            )
            .into_any_element();
    }
    let preview = queued_message_preview(&item.prompt);
    let counts = [
        ("image", preview.images),
        ("link-2", preview.references),
        ("book-open", preview.skills),
    ];
    let dragged = DraggedItem {
        id: id.clone(),
        text: preview.text.clone(),
    };
    let drop_order = order.to_vec();
    div()
        .id(SharedString::from(format!("queue-row-{id}")))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.))
        .pr(px(4.))
        .rounded(px(6.))
        .drag_over::<DraggedItem>(move |style, _, _, _| style.bg(alpha(p.primary, 0.08)))
        .on_drop(cx.listener(move |this, dragged: &DraggedItem, _, cx| {
            let moved = move_queue_item(&drop_order, dragged.id.clone(), drop_order[index].clone());
            if let Some(order) = moved {
                this.reorder_queue(order, cx);
            }
        }))
        .child(
            div()
                .id(SharedString::from(format!("queue-grip-{id}")))
                .w(px(28.))
                .h(px(40.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(icon("grip-vertical", 15., alpha(p.t300, 0.6)))
                .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone())),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .text_style(TextStyle::new(13.5))
                .text_color(p.fg)
                .child(preview.text.clone()),
        )
        .children(
            counts
                .into_iter()
                .filter(|(_, n)| *n > 0)
                .map(|(glyph, n)| {
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(2.))
                        .text_style(TextStyle::new(12.))
                        .text_color(p.t300)
                        .child(icon(glyph, 12., p.t300))
                        .child(n.to_string())
                }),
        )
        .child(
            action(
                SharedString::from(format!("queue-edit-button-{id}")),
                "pencil",
                cx,
            )
            .on_click({
                let id = id.clone();
                let prompt = item.prompt.clone();
                cx.listener(move |this, _, window, cx| {
                    this.begin_queue_edit(id.clone(), &prompt, window, cx)
                })
            }),
        )
        .when(!screen.cloud_result.blocks_send(), |row| {
            row.child(
                action(
                    SharedString::from(format!("queue-send-{id}")),
                    "send-horizontal",
                    cx,
                )
                .on_click({
                    let id = id.clone();
                    cx.listener(move |this, _, _, cx| this.send_queued_now(id.clone(), cx))
                }),
            )
        })
        .child(
            action(SharedString::from(format!("unqueue-{id}")), "x", cx).on_click({
                let id = id.clone();
                cx.listener(move |this, _, _, cx| this.unqueue(id.clone(), cx))
            }),
        )
        .into_any_element()
}

impl SessionScreen {
    pub(super) fn toggle_queue_collapsed(&mut self, cx: &mut Context<Self>) {
        if self.queue_edit.is_some() {
            self.queue_edit = None;
            self.memory.queue_collapsed = true;
        } else {
            self.memory.queue_collapsed = !self.memory.queue_collapsed;
        }
        cx.notify();
    }

    pub(super) fn begin_queue_edit(
        &mut self,
        id: String,
        prompt: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let field = TextArea::build(cx);
        let (_, text) = split_queued_message(prompt);
        field.update(cx, |field, cx| field.set_content(text, cx));
        cx.observe(&field, |_, _, cx| cx.notify()).detach();
        // The person just asked to edit this row: the field takes the keyboard.
        let focus = field.read(cx).focus_handle();
        window.focus(&focus, cx);
        window.request_virtual_keyboard();
        self.queue_edit = Some(QueueEdit { id, field });
        cx.notify();
    }

    pub(super) fn save_queue_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = &self.queue_edit else {
            return;
        };
        let Some(item) = self.streamed.queue.iter().find(|q| q.id == edit.id) else {
            self.queue_edit = None;
            cx.notify();
            return;
        };
        let text = edit.field.read(cx).content().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let call = self.service.update_queued(
            &self.session_id,
            &item.id,
            rewrite_queued_text(&item.prompt, &text),
        );
        self.queue_call(call, true, cx);
    }

    fn send_queued_now(&mut self, id: String, cx: &mut Context<Self>) {
        if self.cloud_result.blocks_send() {
            return;
        }
        let call = self.service.send_queued_now(&self.session_id, &id);
        self.queue_call(call, false, cx);
    }

    fn reorder_queue(&mut self, order: Vec<String>, cx: &mut Context<Self>) {
        let call = self.service.reorder_queue(&self.session_id, order);
        self.queue_call(call, false, cx);
    }

    /// Runs a queue change; a refusal says so and keeps the edit open.
    fn queue_call(
        &mut self,
        call: impl std::future::Future<Output = Result<(), crate::api::ApiError>> + 'static,
        ends_edit: bool,
        cx: &mut Context<Self>,
    ) {
        let task = cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| match result {
                Ok(()) => {
                    if ends_edit {
                        this.queue_edit = None;
                    }
                    cx.notify();
                }
                Err(error) => this.toast("Failed to update the queue", Some(error.message), cx),
            })
            .ok();
        });
        self._tasks.push(task);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_headline_counts_the_queue() {
        assert_eq!(headline(2), "2 in queue");
        assert_eq!(queue_rows_max_height(false), QUEUE_MAX_HEIGHT);
        assert_eq!(queue_rows_max_height(true), QUEUE_MAX_HEIGHT_IME);
        assert!(queue_rows_max_height(true) < queue_rows_max_height(false));
    }
}
