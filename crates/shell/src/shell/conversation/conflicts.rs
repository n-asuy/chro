//! Session conflict tray: the stopped rebase/merge/cherry-pick/revert shown
//! as a one-line status docked to the composer's top edge, with handing the
//! resolution to the agent as the primary action.

use super::*;
use crate::review_state::{conflict_resolution_prompt, session_conflict};
use ui_core::i18n::CountMessageKey;

/// Everything the tray reads about one session's stopped git operation.
struct ConflictSource<'a> {
    scope: backend_protocol::GitScope,
    status: &'a backend_protocol::BranchStatusResponse,
    branch: &'a str,
    target: &'a str,
    scratch: bool,
    busy: bool,
}

/// What the tray shows, shared by the rendered tray and its accessibility
/// nodes.
pub(in crate::shell) struct ConflictTrayView {
    pub scope: backend_protocol::GitScope,
    pub title: String,
    pub route: Option<String>,
    pub files: Vec<String>,
    pub total: usize,
    pub file_count: String,
    pub stopped: bool,
    pub actionable: bool,
    pub abort_label: String,
}

/// The tray's own height below its status row, hidden behind the card's
/// rounded top corners.
const TRAY_TUCK: f32 = 16.0;

impl ChroShell {
    fn conflict_source<'a>(&'a self, tab_id: TabId, cx: &'a App) -> Option<ConflictSource<'a>> {
        let task_id = self.task_id_for_tab(tab_id)?;
        let task = self.sessions.read(cx).backend_task(task_id)?;
        let scratch = self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .any(|project| project.id == task.project_id && project.is_general);
        let run_id = self.selected_run_id_for_tab(tab_id, cx)?;
        let run = self.run_by_id(run_id, cx)?;
        let scope = backend_protocol::GitScope::Run(run_id);
        let review = self.workspace_store.read(cx).reviews().state(scope)?;
        let status = review.snapshot.branch_status.as_ref()?;
        Some(ConflictSource {
            scope,
            status,
            branch: run.branch_name.as_deref().unwrap_or(""),
            target: status
                .target_branch
                .as_deref()
                .or(run.target_branch.as_deref())
                .unwrap_or(""),
            scratch,
            busy: review.active_operation.is_some(),
        })
    }

    pub(in crate::shell) fn conflict_tray_view(
        &self,
        tab_id: TabId,
        cx: &App,
    ) -> Option<ConflictTrayView> {
        let source = self.conflict_source(tab_id, cx)?;
        let conflict = session_conflict(
            source.scratch,
            source.status,
            self.tab_is_sending(tab_id, cx),
            source.busy,
        )?;
        let operation = self.text(conflict.operation);
        Some(ConflictTrayView {
            scope: source.scope,
            title: self
                .text(if conflict.stopped {
                    T::ConflictStoppedTitle
                } else {
                    T::ConflictPausedTitle
                })
                .replace("{operation}", operation),
            route: (!source.branch.is_empty() && !source.target.is_empty())
                .then(|| format!("{} → {}", source.branch, source.target)),
            files: conflict
                .files
                .iter()
                .map(|file| (*file).to_owned())
                .collect(),
            total: conflict.total,
            file_count: self
                .locale()
                .format_count(CountMessageKey::ConflictedFiles, conflict.total),
            stopped: conflict.stopped,
            actionable: conflict.actionable,
            abort_label: self
                .text(T::ConflictAbort)
                .replace("{operation}", operation),
        })
    }

    /// Returns the tray (painted behind the composer card) and its menu
    /// (painted above the card), mirroring the execution-options tray.
    pub(super) fn session_conflict_tray(
        &self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, Option<AnyElement>)> {
        let view = self.conflict_tray_view(tab_id, cx)?;
        let actionable = view.actionable;
        let expanded = view.total > 0 && self.conflict_files_expanded.contains(&tab_id);
        let menu_open = self.conflict_menu == Some(tab_id);

        let files_toggle = (view.total > 0).then(|| {
            div()
                .id(SharedString::from(format!(
                    "conflict-files-toggle-{tab_id}"
                )))
                .flex_none()
                .h(px(26.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .px(px(8.0))
                .rounded_full()
                .text_color(p::muted())
                .cursor_pointer()
                .hover(|style| style.bg(p::primary_alpha(0.06)).text_color(p::text()))
                .on_click(cx.listener(move |shell, event: &ClickEvent, _window, cx| {
                    if event.standard_click() {
                        cx.stop_propagation();
                        shell.toggle_conflict_files(tab_id, cx);
                    }
                }))
                .child(view.file_count.clone())
                .child(icon(
                    if expanded {
                        "chevron-up"
                    } else {
                        "chevron-down"
                    },
                    14.0,
                    p::muted(),
                ))
        });

        let resolve = div()
            .id(SharedString::from(format!("conflict-resolve-{tab_id}")))
            .flex_none()
            .h(px(26.0))
            .flex()
            .items_center()
            .px(px(11.0))
            .rounded_full()
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .text_color(p::text())
            .when(actionable, |button| {
                button
                    .shadow_sm()
                    .cursor_pointer()
                    .hover(|style| style.bg(p::hover()))
            })
            .when(!actionable, |button| button.opacity(0.5))
            .on_click(cx.listener(move |shell, event: &ClickEvent, _window, cx| {
                if event.standard_click() {
                    cx.stop_propagation();
                    shell.resolve_session_conflicts(tab_id, cx);
                }
            }))
            .child(self.text(T::ConflictResolveWithAgent));

        let more = div()
            .id(SharedString::from(format!("conflict-more-{tab_id}")))
            .flex_none()
            .size(px(26.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor_pointer()
            .when(menu_open, |button| button.bg(p::hover()))
            .hover(|style| style.bg(p::hover()))
            .on_click(cx.listener(move |shell, event: &ClickEvent, _window, cx| {
                if event.standard_click() {
                    cx.stop_propagation();
                    shell.toggle_conflict_menu(tab_id, cx);
                }
            }))
            .gap(px(3.0))
            .children((0..3).map(|_| div().size(px(3.5)).rounded_full().bg(p::muted())));

        let file_rows = expanded.then(|| {
            let hidden = view.total - view.files.len();
            div()
                .flex()
                .flex_col()
                .pl(px(22.0))
                .pb(px(4.0))
                .children(view.files.iter().enumerate().map(|(index, file)| {
                    let path = file.clone();
                    div()
                        .id(SharedString::from(format!(
                            "conflict-file-{tab_id}-{index}"
                        )))
                        .h(px(26.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(8.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(p::primary_alpha(0.06)))
                        .on_click(cx.listener(move |shell, event: &ClickEvent, _window, cx| {
                            if event.standard_click() {
                                cx.stop_propagation();
                                shell.show_conflicts_in_diff(tab_id, Some(path.clone()), cx);
                            }
                        }))
                        .child(icon("file-diff", 14.0, p::muted()))
                        .child(div().min_w_0().truncate().child(file.clone()))
                }))
                .when(hidden > 0, |rows| {
                    rows.child(
                        div()
                            .id(SharedString::from(format!("conflict-file-rest-{tab_id}")))
                            .h(px(26.0))
                            .flex()
                            .items_center()
                            .px(px(8.0))
                            .rounded(px(6.0))
                            .text_color(p::muted())
                            .cursor_pointer()
                            .hover(|style| style.bg(p::primary_alpha(0.06)))
                            .on_click(cx.listener(move |shell, event: &ClickEvent, _window, cx| {
                                if event.standard_click() {
                                    cx.stop_propagation();
                                    shell.show_conflicts_in_diff(tab_id, None, cx);
                                }
                            }))
                            .child(self.text(T::ConflictShowInDiff)),
                    )
                })
        });

        let tray = div()
            .id(SharedString::from(format!("session-conflicts-{tab_id}")))
            .w_full()
            .flex()
            .flex_col()
            .rounded_t(px(16.0))
            .bg(p::composer_tray_bg())
            .px(px(8.0))
            .pt(px(4.0))
            .pb(px(TRAY_TUCK + 4.0))
            .text_size(px(13.0))
            .child(
                div()
                    .h(px(32.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .pl(px(6.0))
                    .child(icon(
                        "triangle-alert",
                        14.0,
                        if view.stopped {
                            p::warning()
                        } else {
                            p::muted()
                        },
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .flex_shrink(1.)
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p::text())
                            .child(view.title.clone()),
                    )
                    .when_some(view.route.clone(), |row, route| {
                        row.child(
                            div()
                                .min_w_0()
                                .flex_shrink(1.)
                                .truncate()
                                .text_color(p::muted())
                                .child(route),
                        )
                    })
                    .child(div().flex_1())
                    .children(files_toggle)
                    .child(resolve)
                    .child(more),
            )
            .children(file_rows)
            .into_any_element();

        let menu = self.surfaces.render(
            format!("conflict-menu-{tab_id}"),
            menu_open.then_some(()),
            POPUP_DURATION,
            |()| {
                let editor_shell = cx.weak_entity();
                let diff_shell = editor_shell.clone();
                let abort_shell = editor_shell.clone();
                div()
                    .absolute()
                    .right(px(8.0))
                    .bottom(relative(1.0))
                    .mb(px(4.0))
                    .w(px(224.0))
                    .p(px(4.0))
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .child(composer_tools_row(
                        "conflict-open-editor",
                        "external-link",
                        self.text(T::ConflictOpenEditor),
                        false,
                        move |event, _window, cx| {
                            if event.standard_click() {
                                cx.stop_propagation();
                                let _ = editor_shell.update(cx, |shell, cx| {
                                    shell.open_conflict_editor(tab_id, cx);
                                });
                            }
                        },
                    ))
                    .child(composer_tools_row(
                        "conflict-show-diff",
                        "file-diff",
                        self.text(T::ConflictShowInDiff),
                        false,
                        move |event, _window, cx| {
                            if event.standard_click() {
                                cx.stop_propagation();
                                let _ = diff_shell.update(cx, |shell, cx| {
                                    shell.show_conflicts_in_diff(tab_id, None, cx);
                                });
                            }
                        },
                    ))
                    .child(
                        div()
                            .my(px(4.0))
                            .mx(px(4.0))
                            .h(px(1.0))
                            .bg(p::card_border()),
                    )
                    .child(
                        div()
                            .id("conflict-abort")
                            .h(px(30.0))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .px(px(8.0))
                            .rounded(px(6.0))
                            .text_size(px(13.0))
                            .text_color(p::error_text())
                            .when(actionable, |row| {
                                row.cursor_pointer().hover(|style| style.bg(p::hover()))
                            })
                            .when(!actionable, |row| row.opacity(0.5))
                            .on_click(move |event: &ClickEvent, _window, cx| {
                                if event.standard_click() && actionable {
                                    cx.stop_propagation();
                                    let _ = abort_shell.update(cx, |shell, cx| {
                                        shell.abort_session_conflicts(tab_id, cx);
                                    });
                                }
                            })
                            .child(icon("rotate-ccw", 16.0, p::error_text()))
                            .child(view.abort_label.clone()),
                    )
                    .popup_motion(PopupSide::Top)
            },
        );
        Some((tray, menu))
    }

    pub(in crate::shell) fn toggle_conflict_files(
        &mut self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) {
        if !self.conflict_files_expanded.remove(&tab_id) {
            self.conflict_files_expanded.insert(tab_id);
        }
        cx.notify();
    }

    pub(in crate::shell) fn toggle_conflict_menu(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        self.composer_tools_menu = None;
        self.runtime_menu = None;
        self.execution_menu = None;
        self.references_popover = None;
        self.conflict_menu = (self.conflict_menu != Some(tab_id)).then_some(tab_id);
        cx.notify();
    }

    /// Opens the right dock's diff for the session, revealing `path` when
    /// one conflicted file was picked.
    pub(in crate::shell) fn show_conflicts_in_diff(
        &mut self,
        tab_id: TabId,
        path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.conflict_menu = None;
        let Some(run_id) = self.selected_run_id_for_tab(tab_id, cx) else {
            return;
        };
        self.open_review_diff(backend_protocol::GitScope::Run(run_id), path, cx);
    }

    pub(in crate::shell) fn abort_session_conflicts(
        &mut self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) {
        self.conflict_menu = None;
        let Some(view) = self.conflict_tray_view(tab_id, cx) else {
            return;
        };
        if view.actionable {
            self.request_review_action(view.scope, ReviewAction::AbortConflicts, cx);
        }
        cx.notify();
    }

    /// Sends the stopped operation to the session's agent as a follow-up,
    /// leaving whatever the user has typed in the composer untouched.
    pub(in crate::shell) fn resolve_session_conflicts(
        &mut self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) {
        let prompt = {
            let Some(source) = self.conflict_source(tab_id, cx) else {
                return;
            };
            let Some(conflict) = session_conflict(
                source.scratch,
                source.status,
                self.tab_is_sending(tab_id, cx),
                source.busy,
            ) else {
                return;
            };
            if !conflict.actionable {
                return;
            }
            conflict_resolution_prompt(self.locale(), &conflict, source.branch, source.target)
        };
        self.conflict_menu = None;
        self.submit_prompt_draft(
            tab_id,
            StoredPromptDraft::plain_text(prompt, self.now_millis()),
            &[],
            cx,
        );
    }

    pub(in crate::shell) fn open_conflict_editor(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        self.conflict_menu = None;
        cx.notify();
        let path = self
            .selected_run_id_for_tab(tab_id, cx)
            .and_then(|run_id| self.run_by_id(run_id, cx))
            .and_then(|run| run.workspace_path.as_ref())
            .map(PathBuf::from);
        let Some(path) = path else {
            self.show_toast(
                self.text(T::ConflictOpenFailed)
                    .replace("{error}", self.text(T::WorkspaceNotSetError)),
                true,
                cx,
            );
            return;
        };
        self.open_in_application(
            path.to_string_lossy().into_owned(),
            self.open_in_app,
            |shell, error, cx| {
                shell.show_toast(
                    shell.text(T::ConflictOpenFailed).replace("{error}", &error),
                    true,
                    cx,
                )
            },
            cx,
        );
    }

    /// Accessibility nodes for the tray, so assistive tech and automation
    /// reach the same actions as the pointer.
    pub(in crate::shell) fn append_conflict_tray_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        key: &str,
        tab_id: TabId,
        composer_origin: (f64, f64),
        cx: &App,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        use accesskit::{Action, Role};
        let (pane_x, composer_y) = composer_origin;

        let Some(view) = self.conflict_tray_view(tab_id, cx) else {
            return;
        };
        let row_y = composer_y - 34.0;
        tree.add(
            parent,
            format!("{key}.conflict.status"),
            Role::Label,
            view.title.clone(),
            view.route.clone(),
            LogicalRect::new(pane_x + 12.0, row_y, 320.0, 26.0),
            NodeState::default(),
            &[],
            None,
        );
        if view.total > 0 {
            tree.add(
                parent,
                format!("{key}.conflict.files"),
                Role::Button,
                view.file_count.clone(),
                None,
                LogicalRect::new(pane_x + 340.0, row_y, 72.0, 26.0),
                NodeState {
                    expanded: Some(self.conflict_files_expanded.contains(&tab_id)),
                    ..NodeState::default()
                },
                &[Action::Click, Action::Focus],
                Some(format!("conflict.files:{tab_id}")),
            );
        }
        tree.add_button(
            parent,
            format!("{key}.conflict.resolve"),
            self.text(T::ConflictResolveWithAgent),
            LogicalRect::new(pane_x + 420.0, row_y, 150.0, 26.0),
            format!("conflict.resolve:{tab_id}"),
            NodeState {
                disabled: !view.actionable,
                ..NodeState::default()
            },
        );
        let menu_open = self.conflict_menu == Some(tab_id);
        tree.add(
            parent,
            format!("{key}.conflict.more"),
            Role::Button,
            self.text(T::ConflictMoreActions),
            None,
            LogicalRect::new(pane_x + 576.0, row_y, 26.0, 26.0),
            NodeState {
                expanded: Some(menu_open),
                ..NodeState::default()
            },
            &[Action::Click, Action::Focus],
            Some(format!("conflict.more:{tab_id}")),
        );
        if menu_open {
            let menu_y = row_y - 112.0;
            let menu = tree.add_container(
                parent,
                format!("{key}.conflict.menu"),
                Role::Menu,
                self.text(T::ConflictMoreActions),
                LogicalRect::new(pane_x + 380.0, menu_y, 224.0, 108.0),
            );
            let items = [
                (
                    "open-editor",
                    self.text(T::ConflictOpenEditor).to_owned(),
                    true,
                ),
                (
                    "show-diff",
                    self.text(T::ConflictShowInDiff).to_owned(),
                    true,
                ),
                ("abort", view.abort_label.clone(), view.actionable),
            ];
            for (index, (name, label, enabled)) in items.into_iter().enumerate() {
                tree.add(
                    menu,
                    format!("{key}.conflict.menu.{name}"),
                    Role::MenuItem,
                    label,
                    None,
                    LogicalRect::new(
                        pane_x + 384.0,
                        menu_y + 4.0 + 34.0 * index as f64,
                        216.0,
                        30.0,
                    ),
                    NodeState {
                        disabled: !enabled,
                        ..NodeState::default()
                    },
                    &[Action::Click],
                    Some(format!("conflict.{name}:{tab_id}")),
                );
            }
        }
        for (index, file) in view
            .files
            .iter()
            .enumerate()
            .filter(|_| self.conflict_files_expanded.contains(&tab_id))
        {
            tree.add(
                parent,
                format!("{key}.conflict.file.{index}"),
                Role::Link,
                file.clone(),
                None,
                LogicalRect::new(
                    pane_x + 30.0,
                    row_y + 30.0 + 26.0 * index as f64,
                    360.0,
                    26.0,
                ),
                NodeState::default(),
                &[Action::Click],
                Some(format!("conflict.file:{tab_id}:{index}")),
            );
        }
    }
}
