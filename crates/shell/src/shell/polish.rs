//! Transient pane presentation, session removal, and archived-worktree settings.

use super::*;
use server_contract::{ArchivedWorktreesEnvelope as ArchivedWorktrees, SessionDeletePlan};

#[derive(Clone)]
pub(super) enum SessionRemoval {
    Archive(Box<backend_protocol::Task>),
    /// Archived sessions are not in the task feed, so a delete carries only
    /// what its dialog and request need.
    Delete {
        task_id: TaskId,
        title: String,
        generation: u64,
        plan: Option<Result<SessionDeletePlan, String>>,
    },
}

#[derive(Clone)]
pub(super) struct ToastAction {
    pub label: String,
    pub task_id: TaskId,
    pub status: TaskStatus,
}

#[derive(Default)]
pub(super) struct PolishState {
    pub removal: Option<SessionRemoval>,
    pub removal_generation: u64,
    pub deleting: HashSet<TaskId>,
    pub limit_input: Option<Entity<TextInput>>,
    pub limit: Option<ArchivedWorktrees>,
    pub limit_loading: bool,
    pub limit_saving: Option<u32>,
    pub limit_generation: u64,
    pub limit_error: Option<String>,
    pub limit_blur: Option<Subscription>,
    /// The value being saved for "Auto-archive after PR merge", shown in the
    /// switch until the server answers.
    pub merge_auto_archive_saving: Option<bool>,
    pub merge_auto_archive_error: Option<String>,
}

pub(super) fn pane_contains(node: &PaneNode, focused: PaneId) -> bool {
    match node {
        PaneNode::Leaf(leaf) => leaf.id == focused,
        PaneNode::Split(split) => split
            .children
            .iter()
            .any(|node| pane_contains(node, focused)),
    }
}

pub(super) fn pane_split_sizes(split: &PaneSplit, focused: PaneId, maximized: bool) -> [f32; 2] {
    if maximized {
        if pane_contains(&split.children[0], focused) {
            return [100.0, 0.0];
        }
        if pane_contains(&split.children[1], focused) {
            return [0.0, 100.0];
        }
    }
    split.sizes
}

fn format_disk_bytes(bytes: u64) -> String {
    if bytes == 0 {
        return "0 B".into();
    }
    let units = ["B", "KB", "MB", "GB", "TB"];
    let index = ((bytes as f64).log(1024.0).floor() as usize).min(units.len() - 1);
    format!(
        "{:.1} {}",
        bytes as f64 / 1024_f64.powi(index as i32),
        units[index]
    )
}

fn parse_limit(input: &str) -> Option<u32> {
    let value = input.trim();
    (!value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
        .then(|| value.parse().ok())
        .flatten()
}

pub(super) fn execution_modes(query: &str, locale: Locale) -> Vec<(bool, &'static str)> {
    let query = query.trim().to_lowercase();
    [
        (true, locale.original_text(T::EnvironmentWorktreeLabel)),
        (false, locale.original_text(T::EnvironmentLocalLabel)),
    ]
    .into_iter()
    .filter(|(_, label)| label.to_lowercase().contains(&query))
    .collect()
}

pub(super) fn maximize_shortcut(key: &str, primary: bool, shift: bool, alt: bool) -> bool {
    primary && shift && !alt && matches!(key, "enter" | "return")
}

fn needs_limit_save(value: u32, saved: Option<u32>, saving: Option<u32>) -> bool {
    saved != Some(value) && saving != Some(value)
}

pub(super) fn delete_description(plan: &SessionDeletePlan, locale: Locale) -> String {
    let mut parts = vec![locale
        .original_text(if plan.worktrees.is_empty() {
            T::DeleteSessionRemoves
        } else {
            T::DeleteSessionRemovesWorktree
        })
        .to_owned()];
    if !plan.worktrees.is_empty() {
        match plan.uncommitted_files {
            None => parts.push(
                locale
                    .original_text(T::DeleteSessionUncommittedUnknown)
                    .into(),
            ),
            Some(count) if count > 0 => parts.push(
                locale
                    .original_text(T::DeleteSessionUncommitted)
                    .replace("{count}", &count.to_string()),
            ),
            _ => {}
        }
    }
    if plan.branch.is_some() {
        parts.push(locale.original_text(T::DeleteSessionKeepsBranch).into());
    }
    parts.push(locale.original_text(T::CannotBeUndone).into());
    parts.concat()
}

fn keep_reason(reason: &serde_json::Value, locale: Locale) -> String {
    let (key, name, value) = match reason.get("kind").and_then(|v| v.as_str()) {
        Some("uncommitted_changes") => (
            T::ArchivedWorktreeKeptUncommitted,
            "count",
            reason["files"].to_string(),
        ),
        Some("git_status_unavailable") => (T::ArchivedWorktreeKeptGitUnknown, "", String::new()),
        Some("processes_running") => (
            T::ArchivedWorktreeKeptProcesses,
            "names",
            reason["processes"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default(),
        ),
        Some("ignored_files") => {
            let names = reason["examples"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            return locale
                .original_text(T::ArchivedWorktreeKeptIgnored)
                .replace("{count}", &reason["files"].to_string())
                .replace("{names}", &names);
        }
        Some("in_use_by_session") => (T::ArchivedWorktreeKeptInUse, "", String::new()),
        Some("removal_failed") => (
            T::ArchivedWorktreeKeptRemovalFailed,
            "error",
            reason["error"].as_str().unwrap_or_default().into(),
        ),
        // Preserve future reason payloads so newer servers remain inspectable.
        _ => return reason.to_string(),
    };
    locale
        .original_text(key)
        .replace(&format!("{{{name}}}"), &value)
}

impl ChroShell {
    pub fn toggle_pane_maximized(&mut self, cx: &mut Context<Self>) {
        if self.workspace.active_project().is_none() || self.modal_surface_covers_panes() {
            return;
        }
        self.pane_maximized = !self.pane_maximized;
        cx.notify();
    }

    pub(super) fn handle_pane_maximize_shortcut(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let modifiers = event.keystroke.modifiers;
        if !maximize_shortcut(
            &event.keystroke.key.to_lowercase(),
            modifiers.secondary(cx),
            modifiers.shift,
            modifiers.alt,
        ) {
            return false;
        }
        self.toggle_pane_maximized(cx);
        window.prevent_default();
        cx.stop_propagation();
        true
    }

    pub(super) fn on_menu_toggle_pane_maximize(
        &mut self,
        _: &crate::workspace_actions::TogglePaneMaximize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_pane_maximized(cx);
        cx.stop_propagation();
    }

    pub(super) fn ensure_archived_limit(&mut self, cx: &mut Context<Self>) {
        if self.polish_state.limit_input.is_none() {
            let input = crate::input_chrome::build_text_input(cx, "GB");
            let owner = cx.weak_entity();
            input.update(cx, |input, _cx| {
                input.set_on_submit(move |_, window, cx| {
                    // TextInput still holds its entity lease during submit.
                    let owner = owner.clone();
                    let window = window.window_handle();
                    cx.defer(move |cx| {
                        let _ = owner.update(cx, |shell, cx| {
                            let _ =
                                window.update(cx, |_, window, cx| shell.focus.focus(window, cx));
                            shell.save_archived_limit(cx);
                        });
                    });
                })
            });
            self.polish_state.limit_input = Some(input);
        }
        if self.polish_state.limit.is_none()
            && !self.polish_state.limit_loading
            && self.polish_state.limit_error.is_none()
        {
            self.load_archived_limit(cx);
        }
    }

    pub(super) fn ensure_archived_limit_blur(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.polish_state.limit_blur.is_some() {
            return;
        }
        if let Some(input) = &self.polish_state.limit_input {
            let focus = input.read(cx).focus_handle();
            self.polish_state.limit_blur =
                Some(cx.on_focus_out(&focus, window, |shell, _, _, cx| {
                    shell.save_archived_limit(cx)
                }));
        }
    }

    fn load_archived_limit(&mut self, cx: &mut Context<Self>) {
        let Some(backend) = self.backend() else {
            return;
        };
        self.polish_state.limit_loading = true;
        let request = async move { backend.archived_worktrees().await };
        cx.spawn(async move |shell, cx| {
            let result = request.await.map_err(|e| e.to_string());
            let _ = shell.update(cx, |shell, cx| {
                shell.polish_state.limit_loading = false;
                match result {
                    Ok(loaded) => {
                        if let Some(input) = &shell.polish_state.limit_input {
                            input.update(cx, |input, cx| {
                                input.set_content(loaded.limit_gb.to_string(), cx)
                            });
                        }
                        shell.polish_state.limit = Some(loaded);
                        shell.polish_state.limit_error = None;
                    }
                    Err(_) => {
                        shell.polish_state.limit_error =
                            Some(shell.text(T::ArchivedWorktreeLimitLoadError).into())
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn save_archived_limit(&mut self, cx: &mut Context<Self>) {
        if self.polish_state.limit_loading {
            return;
        }
        let Some(input) = &self.polish_state.limit_input else {
            return;
        };
        let Some(limit) = parse_limit(input.read(cx).content()) else {
            self.polish_state.limit_error = Some(self.text(T::ArchivedWorktreeLimitInvalid).into());
            cx.notify();
            return;
        };
        self.polish_state.limit_error = None;
        if !needs_limit_save(
            limit,
            self.polish_state.limit.as_ref().map(|saved| saved.limit_gb),
            self.polish_state.limit_saving,
        ) {
            return;
        }
        let Some(backend) = self.backend() else {
            return;
        };
        self.polish_state.limit_saving = Some(limit);
        self.polish_state.limit_error = None;
        self.polish_state.limit_generation = self.polish_state.limit_generation.wrapping_add(1);
        let generation = self.polish_state.limit_generation;
        let request = async move {
            backend
                .update_archived_worktree_limit(
                    &server_contract::UpdateArchivedWorktreeLimitRequest { limit_gb: limit },
                )
                .await
        };
        cx.spawn(async move |shell, cx| {
            let result = request.await.map_err(|e| e.to_string());
            let _ = shell.update(cx, |shell, cx| {
                if shell.polish_state.limit_generation != generation {
                    return;
                }
                shell.polish_state.limit_saving = None;
                match result {
                    Ok(saved) => {
                        let previous = saved.report.as_ref().map(|report| report.checked_at);
                        if let Some(input) = &shell.polish_state.limit_input {
                            input.update(cx, |input, cx| {
                                input.set_content(saved.limit_gb.to_string(), cx)
                            });
                        }
                        shell.polish_state.limit = Some(saved);
                        shell.poll_archived_limit(generation, previous, cx);
                    }
                    Err(_) => {
                        shell.polish_state.limit_error =
                            Some(shell.text(T::ArchivedWorktreeLimitSaveError).into())
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Turn "Auto-archive after PR merge" on or off.
    pub(super) fn set_merge_auto_archive(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.polish_state.merge_auto_archive_saving.is_some() {
            return;
        }
        let Some(backend) = self.backend() else {
            return;
        };
        self.polish_state.merge_auto_archive_saving = Some(enabled);
        self.polish_state.merge_auto_archive_error = None;
        let request = async move {
            backend
                .update_merge_auto_archive(&server_contract::UpdateMergeAutoArchiveRequest {
                    enabled,
                })
                .await
        };
        cx.spawn(async move |shell, cx| {
            let result = request.await.map_err(|e| e.to_string());
            let _ = shell.update(cx, |shell, cx| {
                shell.polish_state.merge_auto_archive_saving = None;
                match result {
                    Ok(saved) => {
                        if let Some(limit) = &mut shell.polish_state.limit {
                            limit.auto_archive_after_merge = saved.auto_archive_after_merge;
                        }
                    }
                    Err(_) => {
                        shell.polish_state.merge_auto_archive_error =
                            Some(shell.text(T::MergeAutoArchiveSaveError).into())
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn merge_auto_archive_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let saved = self
            .polish_state
            .limit
            .as_ref()
            .map(|limit| limit.auto_archive_after_merge);
        let checked = self
            .polish_state
            .merge_auto_archive_saving
            .or(saved)
            .unwrap_or(false);
        let disabled = saved.is_none() || self.polish_state.merge_auto_archive_saving.is_some();
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .pb(px(12.0))
            .border_b_1()
            .border_color(p::card_border_alpha(0.3))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(self.text(T::MergeAutoArchiveTitle)),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(p::muted())
                                    .child(self.text(T::MergeAutoArchiveDescription)),
                            ),
                    )
                    .child(crate::settings_view::switch(
                        "merge-auto-archive",
                        checked,
                        disabled,
                        cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                            if event.standard_click() {
                                shell.set_merge_auto_archive(!checked, cx);
                            }
                        }),
                    )),
            )
            .when_some(
                self.polish_state.merge_auto_archive_error.clone(),
                |row, error| {
                    row.child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p::error_text())
                            .child(error),
                    )
                },
            )
            .into_any_element()
    }

    fn poll_archived_limit(
        &self,
        generation: u64,
        previous: Option<chrono::DateTime<chrono::Utc>>,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.backend() else {
            return;
        };
        cx.spawn(async move |shell, cx| {
            for _ in 0..60 {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let active = shell
                    .update(cx, |shell, _cx| {
                        shell.polish_state.limit_generation == generation
                            && shell.settings_state.settings_section
                                == crate::settings_view::SettingsSection::Developer
                            && shell.settings_state.settings_modal_open
                    })
                    .unwrap_or(false);
                if !active {
                    break;
                }
                let backend = backend.clone();
                let request = async move { backend.archived_worktrees().await };
                if let Ok(loaded) = request.await {
                    if loaded
                        .report
                        .as_ref()
                        .is_some_and(|report| Some(&report.checked_at) != previous.as_ref())
                    {
                        let _ = shell.update(cx, |shell, cx| {
                            if shell.polish_state.limit_generation == generation {
                                shell.polish_state.limit = Some(loaded);
                                cx.notify();
                            }
                        });
                        break;
                    }
                }
            }
        })
        .detach();
    }

    pub(super) fn archived_limit_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let usage = self
            .polish_state
            .limit
            .as_ref()
            .and_then(|limit| limit.report.as_ref())
            .map(|report| {
                self.text(T::ArchivedWorktreeLimitUsage)
                    .replace("{used}", &format_disk_bytes(report.total_bytes))
                    .replace(
                        "{limit}",
                        &report
                            .limit_bytes
                            .map(format_disk_bytes)
                            .unwrap_or_else(|| self.text(T::ArchivedWorktreeLimitUnlimited).into()),
                    )
                    .replace("{count}", &report.worktree_count.to_string())
            })
            .unwrap_or_else(|| self.text(T::ArchivedWorktreeLimitPending).into());
        let kept = self
            .polish_state
            .limit
            .as_ref()
            .and_then(|limit| limit.report.as_ref())
            .map(|report| report.kept.clone())
            .unwrap_or_default();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .px(px(crate::settings_view::SETTINGS_ROW_PADDING_X))
            .py(px(crate::settings_view::SETTINGS_ROW_PADDING_Y))
            .rounded(px(crate::settings_view::SETTINGS_CARD_RADIUS))
            .border_1()
            .border_color(p::card_border_alpha(0.35))
            .bg(p::card_bg())
            .child(self.merge_auto_archive_row(cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(crate::settings_view::SETTINGS_ROW_TITLE_SIZE))
                                    .line_height(px(
                                        crate::settings_view::SETTINGS_ROW_TITLE_LINE_HEIGHT,
                                    ))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(self.text(T::ArchivedWorktreeLimitTitle)),
                            )
                            .child(
                                div()
                                    .text_size(px(crate::settings_view::SETTINGS_DESCRIPTION_SIZE))
                                    .line_height(px(
                                        crate::settings_view::SETTINGS_DESCRIPTION_LINE_HEIGHT,
                                    ))
                                    .text_color(p::muted())
                                    .child(self.text(T::ArchivedWorktreeLimitDescription)),
                            ),
                    )
                    .when_some(self.polish_state.limit_input.clone(), |row, input| {
                        row.child(
                            self.laid_out_for(
                                vec!["settings.archived-limit".into()],
                                input_chrome(&input, cx)
                                    .w(px(80.0))
                                    .h(px(28.0))
                                    .flex()
                                    .items_center()
                                    .px(px(8.0))
                                    .rounded(px(6.0))
                                    .border_1()
                                    .border_color(p::card_border())
                                    .bg(p::canvas())
                                    .text_size(px(crate::settings_view::SETTINGS_CONTROL_TEXT_SIZE))
                                    .when(self.polish_state.limit_loading, |input| {
                                        input.opacity(0.4)
                                    })
                                    .child(input),
                            ),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(crate::settings_view::SETTINGS_DESCRIPTION_SIZE))
                            .text_color(p::muted())
                            .child("GB"),
                    ),
            )
            .child(
                div()
                    .text_size(px(crate::settings_view::SETTINGS_DESCRIPTION_SIZE))
                    .line_height(px(crate::settings_view::SETTINGS_DESCRIPTION_LINE_HEIGHT))
                    .text_color(p::muted())
                    .child(usage),
            )
            .when(!kept.is_empty(), |section| {
                section.child(
                    div()
                        .text_size(px(crate::settings_view::SETTINGS_META_SIZE))
                        .text_color(p::muted())
                        .child(self.text(T::ArchivedWorktreeLimitKeptTitle)),
                )
            })
            .children(kept.into_iter().map(|kept| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .font_family(p::MONO_FONT)
                            .text_size(px(crate::settings_view::SETTINGS_META_SIZE))
                            .line_height(px(crate::settings_view::SETTINGS_META_LINE_HEIGHT))
                            .child(kept.worktree.path),
                    )
                    .child(
                        div()
                            .text_size(px(crate::settings_view::SETTINGS_META_SIZE))
                            .text_color(p::muted())
                            .child(format!(
                                "{} · {}",
                                format_disk_bytes(kept.worktree.size_bytes),
                                keep_reason(&kept.reason, self.locale())
                            )),
                    )
            }))
            .when_some(self.polish_state.limit_error.clone(), |section, error| {
                section
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p::error_text())
                            .child(error),
                    )
                    .child(
                        div()
                            .id("archived-limit-retry")
                            .cursor_pointer()
                            .text_size(px(12.0))
                            .child(self.text(T::ReloadButton))
                            .on_click(
                                cx.surface_listener(|shell, _, _, cx| {
                                    shell.load_archived_limit(cx)
                                }),
                            ),
                    )
            })
            .into_any_element()
    }

    pub(super) fn request_session_delete(&mut self, task_id: TaskId, cx: &mut Context<Self>) {
        let title = self
            .sessions
            .read(cx)
            .display_task(task_id)
            .map(|task| task.title)
            .or_else(|| {
                self.archive_list
                    .as_ref()
                    .and_then(|list| list.rows().iter().find(|row| row.id == task_id))
                    .map(|row| row.title.clone())
            });
        let (Some(title), Some(backend)) = (title, self.backend()) else {
            return;
        };
        self.dismiss_sidebar_preview();
        self.session_menu = None;
        self.close_archive_popover();
        self.polish_state.removal_generation = self.polish_state.removal_generation.wrapping_add(1);
        let generation = self.polish_state.removal_generation;
        self.polish_state.removal = Some(SessionRemoval::Delete {
            task_id,
            title,
            generation,
            plan: None,
        });
        self.confirmation_focus = ConfirmationButton::Cancel;
        let request = async move { backend.task_delete_plan(task_id).await };
        cx.spawn(async move |shell, cx| {
            let result = request.await.map_err(|e| e.to_string());
            let _ = shell.update(cx, |shell, cx| {
                if let Some(SessionRemoval::Delete {
                    generation: current,
                    plan,
                    ..
                }) = &mut shell.polish_state.removal
                {
                    if *current == generation {
                        *plan = Some(result);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn archive_session_now(
        &mut self,
        task: backend_protocol::Task,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.backend() else {
            return;
        };
        let id = task.id;
        let busy = self.session_activity(&task, cx).is_busy();
        let previous = task.status;
        let request = async move {
            let client = backend;
            if busy {
                client.cancel_task(id).await?;
            }
            client.update_task_status(id, TaskStatus::Cancelled).await
        };
        cx.spawn(async move |shell, cx| {
            let result = request.await.map_err(|e| e.to_string());
            let _ = shell.update(cx, |shell, cx| match result {
                Ok(task) => {
                    shell.api.publish_task_record(task);
                    shell.show_action_toast(
                        shell.text(T::SessionArchived).into(),
                        ToastAction {
                            label: shell.text(T::Undo).into(),
                            task_id: id,
                            status: previous,
                        },
                        cx,
                    );
                }
                Err(error) => {
                    shell.show_toast_details(shell.text(T::ArchiveFailed).into(), Some(error), cx)
                }
            });
        })
        .detach();
    }

    pub(super) fn confirm_session_removal(&mut self, cx: &mut Context<Self>) {
        match self.polish_state.removal.clone() {
            Some(SessionRemoval::Archive(task)) => {
                self.polish_state.removal = None;
                self.archive_session_now(*task, cx);
            }
            Some(SessionRemoval::Delete {
                task_id,
                title,
                plan: Some(Ok(_)),
                ..
            }) => {
                let Some(backend) = self.backend() else {
                    return;
                };
                self.polish_state.removal = None;
                self.polish_state.deleting.insert(task_id);
                self.sidebar_rows_fingerprint.set(None);
                let tabs = self.workspace.layout.tabs().iter().filter(|tab| matches!(tab.kind, TabKind::Session { task_id: Some(id), .. } if id == task_id)).map(|tab| tab.id).collect::<Vec<_>>();
                for tab in tabs {
                    self.close_tab(tab, cx);
                }
                let request = async move { backend.delete_task(task_id).await };
                cx.spawn(async move |shell, cx| {
                    let result = request.await.map_err(|e| e.to_string());
                    let _ = shell.update(cx, |shell, cx| {
                        let key = if result.is_ok() {
                            T::SessionDeleted
                        } else {
                            T::DeleteSessionFailed
                        };
                        let title = shell.text(key).replace(
                            "{title}",
                            if title.is_empty() {
                                shell.text(T::SessionUnresolved)
                            } else {
                                &title
                            },
                        );
                        match result {
                            Ok(()) => shell.show_toast(title, false, cx),
                            Err(error) => {
                                shell.polish_state.deleting.remove(&task_id);
                                shell.sidebar_rows_fingerprint.set(None);
                                shell.show_toast_details(title, Some(error), cx);
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            _ => {}
        }
        cx.notify();
    }

    pub(super) fn session_removal_dialog(
        &self,
        pending: SessionRemoval,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (title, description, label, enabled, paths) = match pending {
            SessionRemoval::Archive(task) => (
                self.text(T::ArchiveRunningTitle).into(),
                self.text(T::ArchiveRunningDescription).replace(
                    "{title}",
                    if task.title.is_empty() {
                        self.text(T::SessionUnresolved)
                    } else {
                        &task.title
                    },
                ),
                self.text(T::StopAndArchive),
                true,
                Vec::new(),
            ),
            SessionRemoval::Delete { title, plan, .. } => {
                let title = self.text(T::DeleteSessionTitle).replace("{title}", &title);
                match plan {
                    Some(Ok(plan)) => (
                        title,
                        delete_description(&plan, self.locale()),
                        self.text(T::DeleteButton),
                        true,
                        plan.worktrees,
                    ),
                    Some(Err(error)) => {
                        (title, error, self.text(T::DeleteButton), false, Vec::new())
                    }
                    None => (
                        title,
                        self.text(T::LoadingMessage).into(),
                        self.text(T::DeleteButton),
                        false,
                        Vec::new(),
                    ),
                }
            }
        };
        let body = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .children(
                paths
                    .into_iter()
                    .map(|path| div().text_size(px(11.0)).child(path)),
            )
            .into_any_element();
        self.blocking_confirmation_dialog_ready(
            "session-removal-backdrop",
            "session-removal-dialog",
            430.0,
            title,
            description,
            Some(body),
            "session-removal-cancel",
            "session-removal-confirm",
            label,
            enabled,
            cx.surface_listener(|shell, _event, _window, cx| shell.confirm_session_removal(cx)),
            cx,
        )
    }

    pub(super) fn show_toast_details(
        &mut self,
        title: String,
        description: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.show_toast(title, true, cx);
        if let Some(toast) = &mut self.toast {
            toast.description = description;
        }
    }

    pub(super) fn show_action_toast(
        &mut self,
        title: String,
        action: ToastAction,
        cx: &mut Context<Self>,
    ) {
        self.show_toast(title, false, cx);
        if let Some(toast) = &mut self.toast {
            toast.action = Some(action);
        }
        let generation = self.toast_generation.wrapping_add(1);
        self.toast_generation = generation;
        if let Some(toast) = &mut self.toast {
            toast.generation = generation;
        }
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(Duration::from_secs(8)).await;
            let _ = shell.update(cx, |shell, cx| {
                if shell
                    .toast
                    .as_ref()
                    .is_some_and(|toast| toast.generation == generation)
                {
                    shell.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn activate_toast_action(&mut self, action: ToastAction, cx: &mut Context<Self>) {
        self.toast = None;
        let Some(backend) = self.backend() else {
            return;
        };
        let request = async move {
            backend
                .update_task_status(action.task_id, action.status)
                .await
        };
        cx.spawn(async move |shell, cx| {
            let result = request.await.map_err(|e| e.to_string());
            let _ = shell.update(cx, |shell, cx| {
                match result {
                    Ok(task) => shell.api.publish_task_record(task),
                    Err(error) => shell.show_toast(error, false, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maximize_chord_does_not_intercept_submit_or_newline() {
        assert!(maximize_shortcut("enter", true, true, false));
        assert!(maximize_shortcut("return", true, true, false));
        assert!(!maximize_shortcut("enter", true, false, false));
        assert!(!maximize_shortcut("enter", false, true, false));
        assert!(!maximize_shortcut("enter", true, true, true));
        assert!(!maximize_shortcut("tab", true, true, false));
    }

    #[test]
    fn environment_search_filters_localized_labels_and_allows_no_results() {
        for locale in [Locale::En, Locale::Ja] {
            assert_eq!(execution_modes("", locale).len(), 2);
            let local = locale.original_text(T::EnvironmentLocalLabel);
            assert_eq!(
                execution_modes(&format!("  {}  ", local.to_uppercase()), locale),
                vec![(false, local)]
            );
            assert!(execution_modes("no-match-123", locale).is_empty());
        }
    }

    #[test]
    fn enter_and_blur_during_one_save_do_not_send_duplicate_writes() {
        assert!(needs_limit_save(1, Some(100), None));
        // Enter starts the write; leaving and re-entering the field while it
        // is in flight must not write the same value again.
        assert!(!needs_limit_save(1, Some(100), Some(1)));
        // Once the response lands, an unchanged blur remains a no-op.
        assert!(!needs_limit_save(1, Some(1), None));
        assert!(needs_limit_save(0, Some(1), None));
    }

    #[test]
    fn limit_accepts_only_whole_u32_gigabytes() {
        for (input, expected) in [
            (" 0 ", Some(0)),
            ("100", Some(100)),
            ("4294967295", Some(u32::MAX)),
            ("4294967296", None),
            ("1.5", None),
            ("-1", None),
            ("+1", None),
            ("", None),
        ] {
            assert_eq!(parse_limit(input), expected, "{input}");
        }
    }

    #[test]
    fn delete_description_matches_removed_artifacts_and_retained_branch() {
        let mut plan = SessionDeletePlan {
            branch: Some("task/test".into()),
            worktrees: vec!["/wt/test".into()],
            uncommitted_files: Some(3),
        };
        let description = delete_description(&plan, Locale::En);
        assert!(description.contains("conversation and worktree"));
        assert!(description.contains('3'));
        assert!(description.contains("branch stays"));
        assert!(!description.contains("logs"));
        plan.uncommitted_files = None;
        assert!(delete_description(&plan, Locale::En).contains("Could not check"));
        plan.worktrees.clear();
        assert!(!delete_description(&plan, Locale::En).contains("worktree"));
    }

    #[test]
    fn retained_worktrees_show_every_reason_and_unknown_payloads() {
        for (reason, expected) in [
            (
                serde_json::json!({"kind":"uncommitted_changes","files":3}),
                "Uncommitted files: 3",
            ),
            (
                serde_json::json!({"kind":"processes_running","processes":["node (82028)"]}),
                "node (82028)",
            ),
            (
                serde_json::json!({"kind":"git_status_unavailable"}),
                "Git status",
            ),
            (
                serde_json::json!({"kind":"removal_failed","error":"denied"}),
                "denied",
            ),
            (serde_json::json!({"kind":"future_reason"}), "future_reason"),
        ] {
            assert!(keep_reason(&reason, Locale::En).contains(expected));
        }
    }

    #[test]
    fn maximizing_changes_only_view_sizes_and_follows_focus() {
        let mut layout = ::workspace::PaneLayout::default();
        let first = layout.focused_pane_id;
        layout.open_tab(TabKind::Overview, Default::default());
        let b = layout
            .open_tab(
                TabKind::File {
                    path: "notes.md".into(),
                    task_run_id: None,
                },
                Default::default(),
            )
            .tab_id;
        layout.split_with_tab(b, first, DropEdge::Right);
        let PaneNode::Split(split) = &layout.root else {
            panic!("split");
        };
        let before = serde_json::to_value(&layout).unwrap();
        assert_eq!(pane_split_sizes(split, first, true), [100.0, 0.0]);
        assert_eq!(
            pane_split_sizes(split, layout.focused_pane_id, true),
            [0.0, 100.0]
        );
        assert_eq!(pane_split_sizes(split, first, false), split.sizes);
        assert_eq!(serde_json::to_value(&layout).unwrap(), before);
    }
}
