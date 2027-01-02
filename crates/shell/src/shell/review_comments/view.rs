//! The review comment surfaces: the line selection in a diff, the inline
//! comment box, the draft cards under their lines, the count badges and the
//! review tray that sends the drafts to the session.

use super::{review_message, CommentAnchor, Destination, DiffSide, GitScope, Kind, ReviewComment};
use crate::shell::*;
use gpui::{FontWeight, Stateful};

/// Lines being picked by a press or drag in a diff's gutter, as row indices
/// into the file's diff lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct ReviewLineSelection {
    pub scope: backend_protocol::GitScope,
    pub path: String,
    pub side: DiffSide,
    pub anchor: usize,
    pub head: usize,
}

impl ReviewLineSelection {
    pub(in crate::shell) fn contains(
        &self,
        index: usize,
        line: &crate::diff_model::DiffLine,
    ) -> bool {
        (self.anchor.min(self.head)..=self.anchor.max(self.head)).contains(&index)
            && self.side.holds(line)
    }
}

/// The open comment box: a new comment on `anchor`, or an edit of a draft.
pub(in crate::shell) struct ReviewComposer {
    pub scope: backend_protocol::GitScope,
    pub path: String,
    pub anchor: CommentAnchor,
    pub editing: Option<u64>,
    /// The selection's first row and column, which Shift+press extends.
    pub origin: Option<(DiffSide, usize)>,
    pub input: Entity<PromptInput>,
}

impl ReviewComposer {
    pub(in crate::shell) fn is_on(&self, scope: backend_protocol::GitScope, path: &str) -> bool {
        self.scope == scope && self.path == path
    }
}

const COMPOSER_MIN_HEIGHT: f32 = 44.0;
const COMPOSER_MAX_HEIGHT: f32 = 160.0;

impl ChroShell {
    fn review_ja(&self) -> bool {
        self.locale() == Locale::Ja
    }

    /// Starts picking lines at `index`. Shift extends the selection the open
    /// comment box was made from.
    pub(in crate::shell) fn begin_review_selection(
        &mut self,
        scope: backend_protocol::GitScope,
        path: &str,
        side: DiffSide,
        index: usize,
        extend: bool,
        cx: &mut Context<Self>,
    ) {
        if self.is_edge() {
            return;
        }
        let anchor = self
            .review_composer
            .as_ref()
            .filter(|composer| extend && composer.is_on(scope, path) && composer.editing.is_none())
            .and_then(|composer| composer.origin)
            .filter(|(origin_side, _)| *origin_side == side)
            .map_or(index, |(_, origin)| origin);
        self.review_selection = Some(ReviewLineSelection {
            scope,
            path: path.to_string(),
            side,
            anchor,
            head: index,
        });
        cx.notify();
    }

    /// Moves the end of the selection being dragged to `index`.
    pub(in crate::shell) fn extend_review_selection(
        &mut self,
        scope: backend_protocol::GitScope,
        path: &str,
        side: DiffSide,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(selection) = self.review_selection.as_mut() else {
            return;
        };
        if selection.scope == scope
            && selection.path == path
            && selection.side == side
            && selection.head != index
        {
            selection.head = index;
            cx.notify();
        }
    }

    /// Ends the drag on `path`'s diff and opens the comment box under the
    /// picked lines.
    pub(in crate::shell) fn finish_review_selection(
        &mut self,
        scope: backend_protocol::GitScope,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .review_selection
            .as_ref()
            .is_some_and(|selection| selection.scope == scope && selection.path == path)
        {
            return;
        }
        let Some(selection) = self.review_selection.take() else {
            return;
        };
        let anchor = self.review_diff_lines(scope, path, cx).and_then(|model| {
            let crate::diff_model::DiffRenderPolicy::Inline(lines) = &model.policy else {
                return None;
            };
            CommentAnchor::from_rows(lines, selection.side, selection.anchor, selection.head)
        });
        let Some(anchor) = anchor else {
            cx.notify();
            return;
        };
        // An unsent comment moves to the new lines instead of being lost.
        let text = self
            .review_composer
            .as_ref()
            .filter(|composer| composer.editing.is_none())
            .map(|composer| composer.input.read(cx).content().to_string())
            .unwrap_or_default();
        self.open_review_composer(
            scope,
            path.to_string(),
            anchor,
            None,
            Some((selection.side, selection.anchor)),
            text,
            window,
            cx,
        );
    }

    /// The rendered diff of `path` in `scope`, as the diff view draws it.
    fn review_diff_lines(
        &self,
        scope: backend_protocol::GitScope,
        path: &str,
        cx: &App,
    ) -> Option<Arc<crate::diff_model::RenderedDiff>> {
        let entry = Self::review_diff_entries(self.workspace_store.read(cx).reviews(), scope)
            .iter()
            .find(|entry| entry.path == path)?
            .clone();
        Some(
            self.diff_render_cache
                .borrow_mut()
                .get(&entry, p::is_dark()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn open_review_composer(
        &mut self,
        scope: backend_protocol::GitScope,
        path: String,
        anchor: CommentAnchor,
        editing: Option<u64>,
        origin: Option<(DiffSide, usize)>,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = if self.review_ja() {
            "コメントを入力"
        } else {
            "Leave a comment"
        };
        let input = PromptInput::build(cx, placeholder);
        let target = cx.weak_entity();
        input.update(cx, |input, cx| {
            input.set_min_height(COMPOSER_MIN_HEIGHT, cx);
            input.set_max_height(COMPOSER_MAX_HEIGHT, cx);
            input.set_content(text, cx);
            // The input is mid-update when it submits, so its text comes
            // with the call rather than being read back from it.
            input.set_on_submit(move |text, _window, cx| {
                let text = text.to_string();
                let _ = target.update(cx, |shell, cx| shell.submit_review_composer(&text, cx));
            });
        });
        input.read(cx).focus_handle().focus(window, cx);
        self.review_composer = Some(ReviewComposer {
            scope,
            path,
            anchor,
            editing,
            origin,
            input,
        });
        cx.notify();
    }

    /// Adds `text` from the comment box as a draft, or saves the edit.
    pub(in crate::shell) fn submit_review_composer(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(composer) = self.review_composer.as_ref() else {
            return;
        };
        let saved = match composer.editing {
            Some(id) => self.review_drafts.edit(composer.scope, id, text),
            None => self
                .review_drafts
                .add(
                    composer.scope,
                    &composer.path,
                    composer.anchor.clone(),
                    text,
                )
                .is_some(),
        };
        if saved {
            self.review_composer = None;
            cx.notify();
        }
    }

    pub(in crate::shell) fn cancel_review_composer(&mut self, cx: &mut Context<Self>) {
        if self.review_composer.take().is_some() {
            cx.notify();
        }
    }

    pub(in crate::shell) fn edit_review_comment(
        &mut self,
        scope: backend_protocol::GitScope,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(comment) = self.review_drafts.get(scope, id).cloned() else {
            return;
        };
        self.open_review_composer(
            scope,
            comment.path,
            comment.anchor,
            Some(id),
            None,
            comment.body,
            window,
            cx,
        );
    }

    pub(in crate::shell) fn delete_review_comment(
        &mut self,
        scope: backend_protocol::GitScope,
        id: u64,
        cx: &mut Context<Self>,
    ) {
        if self
            .review_composer
            .as_ref()
            .is_some_and(|composer| composer.scope == scope && composer.editing == Some(id))
        {
            self.review_composer = None;
        }
        if self.review_drafts.remove(scope, id) {
            cx.notify();
        }
    }

    pub(in crate::shell) fn clear_review_drafts(
        &mut self,
        scope: backend_protocol::GitScope,
        cx: &mut Context<Self>,
    ) {
        self.review_drafts.take(scope);
        if self
            .review_composer
            .as_ref()
            .is_some_and(|composer| composer.scope == scope && composer.editing.is_some())
        {
            self.review_composer = None;
        }
        cx.notify();
    }

    /// The session the scope's review goes back to: the run's session, or
    /// for a project diff the session last opened in that project.
    pub(in crate::shell) fn review_send_target(
        &self,
        scope: backend_protocol::GitScope,
        cx: &App,
    ) -> Option<backend_protocol::Task> {
        let sessions = self.sessions.read(cx);
        match scope {
            // Runs are held only for sessions whose conversation was opened;
            // a diff tab restored on its own finds its session by the
            // worktree branch the diff is read from.
            backend_protocol::GitScope::Run(run_id) => sessions
                .run(run_id)
                .and_then(|run| sessions.display_task(run.task_id))
                .or_else(|| {
                    let review = self.workspace_store.read(cx).reviews().state(scope)?;
                    let branch = review.snapshot.status.as_ref()?.current_branch.as_deref()?;
                    sessions
                        .backend_tasks()
                        .iter()
                        .find(|task| {
                            Some(task.project_id)
                                == self
                                    .workspace
                                    .active_project()
                                    .and_then(|p| p.server_project_id)
                                && task.branch.as_deref() == Some(branch)
                        })
                        .and_then(|task| sessions.display_task(task.id))
                }),
            backend_protocol::GitScope::Project(project_id) => self
                .session_ui
                .active_task
                .and_then(|task_id| sessions.display_task(task_id))
                .filter(|task| task.project_id == project_id),
        }
    }

    fn review_project(&self, scope: GitScope, cx: &App) -> Option<backend_protocol::ProjectId> {
        match scope {
            GitScope::Project(id) => Some(id),
            GitScope::Run(_) => self
                .review_send_target(scope, cx)
                .map(|t| t.project_id)
                .or_else(|| {
                    self.workspace
                        .active_project()
                        .and_then(|p| p.server_project_id)
                }),
        }
    }

    fn review_destinations(&self, scope: GitScope, cx: &App) -> Vec<(Destination, String)> {
        let Some(project) = self.review_project(scope, cx) else {
            return vec![];
        };
        let ja = self.review_ja();
        let current = self.review_send_target(scope, cx);
        let mut choices = Vec::new();
        if current.is_some() {
            choices.push((
                Destination::Current,
                if ja {
                    "このセッション"
                } else {
                    "This session"
                }
                .into(),
            ));
        }
        for task in self.sessions.read(cx).backend_tasks().iter() {
            if task.project_id == project
                && task.archived_at.is_none()
                && !task.worktree_deleted
                && !current.as_ref().is_some_and(|t| t.id == task.id)
            {
                choices.push((Destination::Session(task.id), task.title.clone()));
            }
        }
        if self
            .workspace
            .active_project()
            .and_then(|p| p.server_project_id)
            == Some(project)
        {
            choices.push((
                Destination::New,
                if ja {
                    "新しいセッションで開く"
                } else {
                    "Open in new session"
                }
                .into(),
            ));
        }
        choices
    }

    fn destination_picker(
        &self,
        scope: GitScope,
        choices: Vec<(Destination, String)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self
            .review_drafts
            .destinations
            .get(&scope)
            .copied()
            .unwrap_or_default();
        let ja = self.review_ja();
        let key = review_scope_key(scope);
        let open = self.review_drafts.menu == Some(scope);
        let label = choices
            .iter()
            .find(|(d, _)| *d == selected)
            .map(|(_, s)| s.clone())
            .unwrap_or_else(|| {
                if ja {
                    "送信先を選択"
                } else {
                    "Choose session"
                }
                .into()
            });
        div()
            .relative()
            .min_w_0()
            .max_w(px(200.))
            .text_size(px(12.))
            .child(
                div()
                    .id(SharedString::from(format!("review-to-{key}")))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .rounded(px(5.))
                    .p(px(4.))
                    .text_color(p::text())
                    .hover(|s| s.bg(p::hover()))
                    .cursor_pointer()
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.review_drafts.menu = (!open).then_some(scope);
                        cx.notify();
                    }))
                    .child(div().flex_none().text_color(p::muted()).child(if ja {
                        "送信先"
                    } else {
                        "To"
                    }))
                    .child(div().min_w_0().truncate().child(label))
                    .child(icon("chevron-down", 12., p::muted())),
            )
            .when(open, |v| {
                let menu = div()
                    .id(SharedString::from(format!("review-to-menu-{key}")))
                    .absolute()
                    .bottom(px(32.))
                    .right_0()
                    .w(px(258.))
                    .max_h(px(232.))
                    .overflow_y_scroll()
                    .occlude()
                    .rounded(px(10.))
                    .p(px(5.))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .shadow_md()
                    .on_mouse_down_out(cx.listener(|s, _: &MouseDownEvent, _, cx| {
                        s.review_drafts.menu = None;
                        cx.notify();
                    }))
                    .children(choices.into_iter().enumerate().map(|(i, (dest, title))| {
                        div()
                            .id(SharedString::from(format!("review-to-choice-{key}-{i}")))
                            .h(px(31.))
                            .px(px(7.))
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .cursor_pointer()
                            .text_color(p::text())
                            .hover(|s| s.bg(p::hover()))
                            .on_click(cx.listener(move |s, _, window, cx| {
                                s.review_drafts.destinations.insert(scope, dest);
                                s.review_drafts.menu = None;
                                s.review_panel_focus.focus(window, cx);
                                cx.notify();
                            }))
                            .child(icon(
                                if dest == selected {
                                    "check"
                                } else if dest == Destination::New {
                                    "plus"
                                } else {
                                    "messages-square"
                                },
                                14.,
                                if dest == selected {
                                    p::blue()
                                } else {
                                    p::muted()
                                },
                            ))
                            .child(div().min_w_0().truncate().child(title))
                    }));
                v.child(gpui::deferred(menu).with_priority(50))
            })
            .into_any_element()
    }

    /// Sends the scope's drafts to its session as one structured message,
    /// opens the conversation, and clears the drafts once it is accepted.
    /// A running session queues the message; an idle one starts a turn.
    pub(in crate::shell) fn send_review_drafts(
        &mut self,
        scope: backend_protocol::GitScope,
        cx: &mut Context<Self>,
    ) {
        let comments = self.review_drafts.comments(scope).to_vec();
        if comments.is_empty() {
            return;
        }
        let ja = self.review_ja();
        let destination = self
            .review_drafts
            .destinations
            .get(&scope)
            .copied()
            .unwrap_or_default();
        if !self
            .review_destinations(scope, cx)
            .iter()
            .any(|(d, _)| *d == destination)
        {
            self.show_toast(
                if ja {
                    "送信先を選択してください"
                } else {
                    "Choose a destination session"
                }
                .into(),
                true,
                cx,
            );
            return;
        }
        let project = self.review_project(scope, cx);
        let task = match destination {
            Destination::New => None,
            Destination::Session(id) => self.sessions.read(cx).display_task(id),
            Destination::Current => self.review_send_target(scope, cx),
        };
        let expected = task.as_ref().map(|t| t.id);
        if let Some(task) = task {
            self.open_session(task.id, task.title, cx);
        } else if destination == Destination::New {
            self.open_session_draft(self.workspace.layout.focused_pane_id, true, cx);
        } else {
            return;
        }
        let tab_id = self
            .workspace
            .layout
            .active_tab()
            .filter(|tab| {
                matches!(tab.kind,TabKind::Session{task_id,..} if task_id==expected)
                    && self.composer_project_context(tab.id, cx).0 == project
            })
            .map(|tab| tab.id);
        let draft = StoredPromptDraft::plain_text(
            review_message(self.locale(), &comments),
            self.now_millis(),
        );
        let sent = tab_id.is_some_and(|tab_id| self.submit_prompt_draft(tab_id, draft, &[], cx));
        if !sent {
            self.show_toast(
                if ja {
                    "レビューを送信できませんでした。下書きは残っています。".into()
                } else {
                    "The review was not sent. Your drafts are kept".into()
                },
                true,
                cx,
            );
            return;
        }
        self.review_drafts.take(scope);
        if self
            .review_composer
            .as_ref()
            .is_some_and(|composer| composer.scope == scope)
        {
            self.review_composer = None;
        }
        cx.notify();
    }

    /// A blue speech-bubble count, as file lists and diff headers show the
    /// drafts on a file.
    pub(in crate::shell) fn review_count_badge(&self, count: usize) -> Option<AnyElement> {
        (count > 0).then(|| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(3.0))
                .text_size(px(11.5))
                .text_color(p::blue())
                .child(icon("messages-square", 12.0, p::blue()))
                .child(count.to_string())
                .into_any_element()
        })
    }

    pub(super) fn review_number_badge(number: usize) -> Div {
        div()
            .flex_none()
            .size(px(17.0))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(p::blue())
            .text_color(p::primary_foreground())
            .text_size(px(10.0))
            .font_weight(FontWeight::SEMIBOLD)
            .child(number.to_string())
    }

    pub(super) fn review_icon_button(
        id: String,
        name: &'static str,
        tooltip: &'static str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        div()
            .id(SharedString::from(id))
            .size(px(22.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.0))
            .cursor_pointer()
            .hover(|style| style.bg(p::hover()))
            .tooltip_text(cx, tooltip, ui_core::MOTION.tooltip_dense_delay)
            .child(icon(name, 13.0, p::muted()))
    }

    /// The draft card under the lines it comments on.
    pub(in crate::shell) fn review_comment_card(
        &self,
        scope: backend_protocol::GitScope,
        comment: &ReviewComment,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ja = self.review_ja();
        let id = comment.id;
        let number = self.review_drafts.number(scope, id).unwrap_or(0);
        let key = format!("{}-{id}", review_scope_key(scope));
        div()
            .group("review-comment")
            .my(px(6.0))
            .max_w(px(760.0))
            .px(px(12.0))
            .py(px(9.0))
            .flex()
            .flex_col()
            .gap(px(5.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .font_family(p::FONT)
            .whitespace_normal()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .text_size(px(12.0))
                    .child(Self::review_number_badge(number))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p::text())
                            .child(if ja { "あなた" } else { "You" }),
                    )
                    .child(
                        div()
                            .px(px(5.0))
                            .rounded(px(4.0))
                            .bg(p::hover())
                            .text_size(px(10.5))
                            .text_color(p::muted())
                            .child(if ja { "下書き" } else { "Draft" }),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p::quiet_text())
                            .child(comment.anchor.location_label(self.locale())),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex()
                            .gap(px(2.0))
                            .invisible()
                            .group_hover("review-comment", |style| style.visible())
                            .child(
                                Self::review_icon_button(
                                    format!("review-comment-edit-{key}"),
                                    "pencil",
                                    if ja { "編集" } else { "Edit comment" },
                                    cx,
                                )
                                .on_click(cx.listener(
                                    move |shell, _event, window, cx| {
                                        shell.edit_review_comment(scope, id, window, cx)
                                    },
                                )),
                            )
                            .child(
                                Self::review_icon_button(
                                    format!("review-comment-delete-{key}"),
                                    "trash-2",
                                    if ja { "削除" } else { "Delete comment" },
                                    cx,
                                )
                                .on_click(cx.listener(
                                    move |shell, _event, _window, cx| {
                                        shell.delete_review_comment(scope, id, cx)
                                    },
                                )),
                            ),
                    ),
            )
            .child(
                div()
                    .pl(px(24.0))
                    .text_size(px(12.5))
                    .line_height(px(19.0))
                    .text_color(p::text())
                    .child(review_body_text(&comment.body)),
            )
            .into_any_element()
    }

    /// The inline box a new or edited comment is written in.
    pub(in crate::shell) fn review_composer_box(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(composer) = self.review_composer.as_ref() else {
            return div().into_any_element();
        };
        let ja = self.review_ja();
        let input = composer.input.clone();
        let submit_input = input.clone();
        let empty = input.read(cx).content().trim().is_empty();
        let file = composer
            .path
            .rsplit('/')
            .next()
            .unwrap_or(&composer.path)
            .to_string();
        div()
            .id("review-comment-composer")
            .my(px(6.0))
            .max_w(px(760.0))
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .border_1()
            .border_color(p::blue())
            .bg(p::card_bg())
            .font_family(p::FONT)
            .whitespace_normal()
            .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                cx.stop_propagation()
            })
            .on_key_down(cx.listener(|shell, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    shell.cancel_review_composer(cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .px(px(12.0))
                    .pt(px(8.0))
                    .pb(px(6.0))
                    .flex()
                    .items_baseline()
                    .gap(px(7.0))
                    .border_b_1()
                    .border_color(p::card_border())
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p::text())
                            .child(composer.anchor.location_label(self.locale())),
                    )
                    .child(
                        div()
                            .font_family(p::MONO_FONT)
                            .text_size(px(11.0))
                            .text_color(p::quiet_text())
                            .child(file),
                    ),
            )
            .child(
                input_chrome(&input, cx)
                    .mx(px(4.0))
                    .my(px(4.0))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .text_size(px(12.5))
                    .child(input),
            )
            .child(
                div()
                    .px(px(12.0))
                    .pb(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(11.0))
                            .text_color(p::quiet_text())
                            .child({
                                let key = secondary_shortcut("↵");
                                match (composer.editing.is_some(), ja) {
                                    (true, true) => format!("{key} で保存 · Esc で閉じる"),
                                    (true, false) => format!("{key} to save · Esc to close"),
                                    (false, true) => format!("{key} で追加 · Esc で閉じる"),
                                    (false, false) => format!("{key} to add · Esc to close"),
                                }
                            }),
                    )
                    .child(
                        div()
                            .id("review-comment-cancel")
                            .px(px(9.0))
                            .h(px(26.0))
                            .flex()
                            .items_center()
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .text_size(px(12.0))
                            .text_color(p::muted())
                            .hover(|style| style.bg(p::hover()).text_color(p::text()))
                            .on_click(cx.listener(|shell, _event, _window, cx| {
                                shell.cancel_review_composer(cx)
                            }))
                            .child(if ja { "キャンセル" } else { "Discard" }),
                    )
                    .child(
                        div()
                            .id("review-comment-submit")
                            .px(px(11.0))
                            .h(px(26.0))
                            .flex()
                            .items_center()
                            .rounded(px(6.0))
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .when(empty, |button| {
                                button
                                    .bg(p::hover())
                                    .text_color(p::muted())
                                    .cursor_not_allowed()
                            })
                            .when(!empty, |button| {
                                button
                                    .bg(p::blue())
                                    .text_color(p::primary_foreground())
                                    .cursor_pointer()
                                    .hover(|style| style.opacity(0.9))
                                    .on_click(cx.listener(move |shell, _event, _window, cx| {
                                        let text = submit_input.read(cx).content().to_string();
                                        shell.submit_review_composer(&text, cx)
                                    }))
                            })
                            .child(match (composer.editing.is_some(), ja) {
                                (true, true) => "保存",
                                (true, false) => "Save",
                                (false, true) => "下書きに追加",
                                (false, false) => "Add to review",
                            }),
                    ),
            )
            .into_any_element()
    }

    fn review_tray_row(
        &self,
        scope: GitScope,
        index: usize,
        comment: &ReviewComment,
        cx: &mut Context<Self>,
    ) -> Div {
        let kind = comment.kind();
        let key = review_scope_key(scope);
        let ja = self.review_ja();
        let jump = comment.clone();
        let id = comment.id;
        let location = comment.short_location();
        let label = match &comment.source {
            Some(source) => {
                format!("{}  {}", source.name, location)
            }
            None => location,
        };
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .rounded(px(5.))
            .hover(|s| s.bg(p::hover()))
            .child(
                div()
                    .id(SharedString::from(format!("review-tray-row-{key}-{id}")))
                    .flex_1()
                    .min_w_0()
                    .h(px(28.))
                    .px(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(!jump.path.is_empty(), |v| {
                        v.cursor_pointer()
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                shell.jump_to_finding(scope, &jump, cx)
                            }))
                    })
                    .child(Self::review_number_badge(index + 1))
                    .child(icon(
                        if kind == Kind::Ci {
                            "circle-x"
                        } else {
                            "messages-square"
                        },
                        13.,
                        if kind == Kind::Ci {
                            p::error_text()
                        } else {
                            p::muted()
                        },
                    ))
                    .child(
                        div()
                            .max_w(px(240.))
                            .truncate()
                            .font_family(p::MONO_FONT)
                            .text_size(px(11.5))
                            .text_color(p::muted())
                            .child(label),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(p::text())
                            .child(review_body_text(&comment.body.replace('\n', " "))),
                    ),
            )
            .child(
                Self::review_icon_button(
                    format!("review-remove-{key}-{id}"),
                    "x",
                    if ja {
                        "下書きから外す"
                    } else {
                        "Remove from drafts"
                    },
                    cx,
                )
                .on_click(cx.listener(move |s, _, _, cx| s.delete_review_comment(scope, id, cx))),
            )
    }

    /// The tray under a diff that holds the scope's drafts until they are
    /// sent back; nothing while there are none.
    pub(in crate::shell) fn review_draft_tray(
        &self,
        scope: backend_protocol::GitScope,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.ensure_pr(scope, cx);
        let comments = self.review_drafts.comments(scope);
        if comments.is_empty() || self.is_edge() {
            return None;
        }
        let ja = self.review_ja();
        let collapsed = self.review_tray_collapsed.contains(&scope);
        let files = self.review_drafts.file_count(scope);
        let choices = self.review_destinations(scope, cx);
        let selected = self
            .review_drafts
            .destinations
            .get(&scope)
            .copied()
            .unwrap_or_default();
        let can_send = choices.iter().any(|(d, _)| *d == selected);
        let key = review_scope_key(scope);
        let summary = if ja {
            format!("{files} ファイル · {} 件", comments.len())
        } else {
            format!(
                "{files} file{} · {} comment{}",
                if files == 1 { "" } else { "s" },
                comments.len(),
                if comments.len() == 1 { "" } else { "s" }
            )
        };
        let header = div()
            .h(px(46.0))
            .flex_none()
            .px(px(12.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .id(SharedString::from(format!("review-tray-toggle-{key}")))
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .cursor_pointer()
                    .on_click(cx.listener(move |shell, _event, _window, cx| {
                        if !shell.review_tray_collapsed.remove(&scope) {
                            shell.review_tray_collapsed.insert(scope);
                        }
                        cx.notify();
                    }))
                    .child(crate::icons::disclosure_chevron(
                        !collapsed,
                        13.0,
                        p::muted(),
                        crate::motion::Motion::new(150, crate::motion::ui_standard_ease),
                    ))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p::text())
                            .child(if ja {
                                "レビューの下書き"
                            } else {
                                "Review drafts"
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p::muted())
                            .child(summary),
                    ),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id(SharedString::from(format!("review-tray-clear-{key}")))
                    .px(px(8.0))
                    .h(px(28.0))
                    .flex()
                    .items_center()
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .text_color(p::muted())
                    .hover(|style| style.bg(p::hover()).text_color(p::text()))
                    .on_click(cx.listener(move |shell, _event, _window, cx| {
                        shell.clear_review_drafts(scope, cx)
                    }))
                    .child(if ja { "すべて消去" } else { "Clear all" }),
            )
            .child(self.destination_picker(scope, choices, cx))
            .child(
                div()
                    .id(SharedString::from(format!("review-tray-send-{key}")))
                    .h(px(30.0))
                    .px(px(12.0))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(7.0))
                    .rounded(px(7.0))
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .when(can_send, |button| {
                        button
                            .bg(p::blue())
                            .text_color(p::primary_foreground())
                            .cursor_pointer()
                            .hover(|style| style.opacity(0.9))
                            .on_click(cx.listener(move |shell, _event, _window, cx| {
                                shell.send_review_drafts(scope, cx)
                            }))
                    })
                    .when(!can_send, |button| {
                        button
                            .bg(p::hover())
                            .text_color(p::muted())
                            .cursor_not_allowed()
                            .tooltip_text(
                                cx,
                                if ja {
                                    "送信するには、セッションから差分を開いてください"
                                } else {
                                    "Open the diff from a session to send it back"
                                },
                                ui_core::MOTION.tooltip_delay,
                            )
                    })
                    .child(icon(
                        "send",
                        13.0,
                        if can_send {
                            p::primary_foreground()
                        } else {
                            p::muted()
                        },
                    ))
                    .child(if ja {
                        "エージェントに送信"
                    } else {
                        "Send to agent"
                    })
                    .child(
                        div()
                            .text_size(px(11.0))
                            .opacity(0.75)
                            .child(secondary_shortcut("↵")),
                    ),
            );
        let body = (!collapsed).then(|| {
            div()
                .id(SharedString::from(format!("review-tray-list-{key}")))
                .max_h(px(192.0))
                .overflow_y_scroll()
                .px(px(12.))
                .pb(px(10.))
                .children(
                    [Kind::Line, Kind::Ci, Kind::Review]
                        .into_iter()
                        .filter_map(|kind| {
                            let count = comments.iter().filter(|c| c.kind() == kind).count();
                            if count == 0 {
                                return None;
                            }
                            Some(
                                div()
                                    .child(
                                        div()
                                            .h(px(22.))
                                            .flex()
                                            .items_center()
                                            .text_size(px(11.5))
                                            .text_color(p::quiet_text())
                                            .child(format!("{} {count}", kind.label(ja))),
                                    )
                                    .children(
                                        comments
                                            .iter()
                                            .enumerate()
                                            .filter(|(_, c)| c.kind() == kind)
                                            .map(|(index, comment)| {
                                                self.review_tray_row(scope, index, comment, cx)
                                            }),
                                    ),
                            )
                        }),
                )
        });
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(p::card_border())
                .bg(p::card_bg())
                .child(header)
                .when_some(body, |tray, body| tray.child(body))
                .into_any_element(),
        )
    }
}

/// A comment body with `code` spans set apart, as the conversation shows
/// inline code. An unpaired backtick stays as typed.
fn review_body_text(body: &str) -> StyledText {
    let parts = body.split('`').collect::<Vec<_>>();
    let unpaired = parts.len() % 2 == 0;
    let mut text = String::with_capacity(body.len());
    let mut runs = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        let last = index + 1 == parts.len();
        if index % 2 == 1 && unpaired && last {
            text.push('`');
            text.push_str(part);
            continue;
        }
        let start = text.len();
        text.push_str(part);
        if index % 2 == 1 && !part.is_empty() {
            runs.push((
                start..text.len(),
                HighlightStyle {
                    background_color: Some(p::hover().into()),
                    ..Default::default()
                },
            ));
        }
    }
    StyledText::new(text).with_highlights(runs)
}
