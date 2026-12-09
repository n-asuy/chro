//! Workspace hydration, persistence, and review-state synchronization.

use super::*;

impl ChroShell {
    pub(super) fn build_composer(
        tab_id: TabId,
        shell: Entity<Self>,
        host: Rc<dyn ui_core::host::Host>,
        locale: Locale,
        cx: &mut Context<Self>,
    ) -> Entity<PromptInput> {
        let composer = PromptInput::build(cx, locale.original_text(T::InputPlaceholder));
        let change_target = shell.clone();
        let popup_target = shell.clone();
        let attachment_target = shell.clone();
        let hover_target = shell.clone();
        let submit_target = shell;
        composer.update(cx, |input, _cx| {
            input.set_strip_zero_width_space(true);
            input.set_on_document_change(move |text, atoms, cursor, _window, cx| {
                let text = text.to_string();
                let atoms = atoms.to_vec();
                change_target.update(cx, |shell, cx| {
                    shell.on_composer_document_change(tab_id, text, atoms, cursor, cx);
                });
            });
            input.set_on_popup_key(move |key, text, window, cx| {
                popup_target.update(cx, |shell, cx| {
                    shell.handle_composer_popover_key(tab_id, key, Some(text), window, cx)
                })
            });
            input.set_on_atom_hover(move |atom, bounds, cx| {
                hover_target.update(cx, |shell, cx| {
                    let task_id = atom.as_ref()
                        .and_then(|atom| serde_json::from_str::<PromptPart>(&atom.payload).ok())
                        .and_then(|part| match part {
                            PromptPart::Session { task_id, .. } => task_id.parse::<TaskId>().ok(),
                            _ => None,
                        })
                        .filter(|id| shell.task_for_ui(*id).is_some());
                    if let (Some(task_id), Some(bounds)) = (task_id, bounds) {
                        if shell.tooltip.clear() { shell.notify_region(regions::Region::Tooltip, cx); }
                        let anchor = SessionPreviewAnchor::Text {
                            left: f32::from(bounds.left()),
                            top: f32::from(bounds.top()),
                            bottom: f32::from(bounds.bottom()),
                        };
                        if shell.sidebar_preview_target != Some(task_id) || shell.sidebar_preview_anchor != anchor {
                            shell.session_preview_hover(task_id, anchor, true, cx);
                        }
                    } else {
                        if let Some(task_id) = shell.sidebar_preview_target {
                            shell.mention_preview_leave(task_id, cx);
                        }
                        if let Some((text, bounds)) = atom.and_then(|atom| atom.tooltip).zip(bounds) {
                            shell.tooltip_anchor = bounds;
                            shell.tooltip_hovered(text, ui_core::MOTION.tooltip_dense_delay, cx);
                        } else if shell.tooltip.clear() {
                            shell.notify_region(regions::Region::Tooltip, cx);
                        }
                    }
                });
            });
            input.set_attachment_paste(
                move || host.read_clipboard(),
                move |files, _window, cx| {
                    attachment_target
                        .update(cx, |shell, cx| shell.attach_pasted_files(tab_id, files, cx))
                },
            );
            input.set_on_submit(move |text, window, cx| {
                let text = text.to_string();
                let sent = submit_target.update(cx, |shell, cx| {
                    shell.handle_composer_submit(tab_id, text, window, cx)
                });
                tracing::debug!(target: "composer", tab = %tab_id, sent, "composer submission completed");
            });
        });
        composer
    }

    pub(super) fn active_review_scope(&self) -> Option<backend_protocol::GitScope> {
        let tab = self.workspace.layout.active_tab();
        match tab.map(|tab| (&tab.kind, tab.id)) {
            Some((TabKind::Diff { run_id }, _)) => Some(backend_protocol::GitScope::Run(*run_id)),
            Some((TabKind::ProjectDiff { project_id }, _)) => {
                Some(backend_protocol::GitScope::Project(*project_id))
            }
            Some((
                TabKind::File {
                    task_run_id: Some(run_id),
                    ..
                },
                _,
            )) => Some(backend_protocol::GitScope::Run(*run_id)),
            Some((
                TabKind::Session {
                    task_id: Some(_), ..
                },
                tab_id,
            )) => self
                .selected_run_id_for_tab(tab_id)
                .map(backend_protocol::GitScope::Run)
                .or_else(|| {
                    self.workspace
                        .active_project()
                        .and_then(|project| project.server_project_id)
                        .map(backend_protocol::GitScope::Project)
                }),
            _ => self
                .workspace
                .active_project()
                .and_then(|project| project.server_project_id)
                .map(backend_protocol::GitScope::Project),
        }
    }

    pub(super) fn run_by_id(
        &self,
        run_id: backend_protocol::RunId,
    ) -> Option<&backend_protocol::Run> {
        self.session_state
            .task_runs
            .values()
            .flat_map(|state| state.runs.iter())
            .find(|run| run.id == run_id)
    }

    pub(super) fn run_uses_worktree(&self, run_id: backend_protocol::RunId) -> bool {
        let Some(run) = self.run_by_id(run_id) else {
            return true;
        };
        if run.worktree_deleted {
            return true;
        }
        let execution_path = run
            .container_ref
            .as_deref()
            .or(run.workspace_path.as_deref());
        let project_path = self
            .workspace
            .active_project()
            .map(|project| project.root.to_string_lossy());
        match (execution_path, project_path.as_deref()) {
            (Some(execution_path), Some(project_path)) => {
                normalize_execution_path(execution_path) != normalize_execution_path(project_path)
            }
            _ => true,
        }
    }

    pub(super) fn active_workspace_scope(&self) -> Option<backend_protocol::WorkspaceScope> {
        let project_scope = || {
            self.workspace
                .active_project()
                .and_then(|project| project.server_project_id)
                .map(backend_protocol::WorkspaceScope::Project)
        };
        let tab = self.workspace.layout.active_tab()?;
        let scope = match &tab.kind {
            TabKind::File {
                task_run_id: Some(run_id),
                ..
            }
            | TabKind::Gallery {
                task_run_id: Some(run_id),
            }
            | TabKind::Diff { run_id } => Some(backend_protocol::WorkspaceScope::Run(*run_id)),
            TabKind::Session {
                task_id: Some(task_id),
                run_id,
            } => {
                let run_id = run_id.or_else(|| self.selected_run_id_for_tab(tab.id));
                crate::files_state::file_tree_session_scope(
                    project_scope(),
                    run_id,
                    run_id.is_none_or(|run| self.run_uses_worktree(run)),
                    self.session_state
                        .task_runs
                        .get(task_id)
                        .is_none_or(|state| state.loading),
                    self.file_tree_held_scope.get(),
                )
            }
            _ => project_scope(),
        };
        self.file_tree_held_scope.set(scope);
        scope
    }

    pub(super) fn visible_review_scope(&self) -> Option<backend_protocol::GitScope> {
        if matches!(
            self.workspace.layout.active_tab().map(|tab| &tab.kind),
            Some(TabKind::Diff { .. } | TabKind::ProjectDiff { .. })
        ) {
            return self.active_review_scope();
        }
        match self.workspace.chrome.right_dock.active_panel {
            Some(RightDockPanel::FileTree) => match self.active_workspace_scope() {
                Some(backend_protocol::WorkspaceScope::Project(project_id)) => {
                    Some(backend_protocol::GitScope::Project(project_id))
                }
                Some(backend_protocol::WorkspaceScope::Run(_)) | None => None,
            },
            Some(RightDockPanel::SourceControl) => self.active_review_scope(),
            Some(RightDockPanel::Search) | None => None,
        }
    }

    pub(super) fn file_resource(
        &self,
        path: &str,
        task_run_id: Option<backend_protocol::RunId>,
    ) -> Option<FileResourceKey> {
        let scope = task_run_id
            .map(backend_protocol::WorkspaceScope::Run)
            .or_else(|| {
                self.workspace
                    .active_project()
                    .and_then(|project| project.server_project_id)
                    .map(backend_protocol::WorkspaceScope::Project)
            })?;
        // Absolute paths outside every workspace root still open: the scope's
        // read endpoints resolve them directly, as a read-only external file.
        if let backend_protocol::WorkspaceScope::Project(id) = scope {
            if let Some(resource) = self
                .file_tree_attached_roots
                .get(&id)
                .into_iter()
                .flatten()
                .find_map(|root| FileResourceKey::attached(scope, &root.absolute_path, path))
            {
                return Some(resource);
            }
        }
        FileResourceKey::new(scope, path).or_else(|| FileResourceKey::external(scope, path))
    }

    /// Fold an absolute conversation path into a known workspace root so it
    /// can bind to a file resource. Agent tool calls report absolute paths;
    /// resources are keyed by workspace-relative ones. Paths outside every
    /// root are returned unchanged.
    pub(super) fn resolve_conversation_file_target(
        &self,
        path: String,
        task_run_id: Option<backend_protocol::RunId>,
    ) -> (String, Option<backend_protocol::RunId>) {
        if !std::path::Path::new(&path).is_absolute() {
            return (path, task_run_id);
        }
        if let Some(run_id) = task_run_id {
            let run_roots = self
                .run_by_id(run_id)
                .into_iter()
                .flat_map(|run| [run.container_ref.as_deref(), run.workspace_path.as_deref()])
                .flatten();
            for root in run_roots {
                if let Some(relative) = relative_to_workspace_root(&path, root) {
                    return (relative, Some(run_id));
                }
            }
        }
        if let Some(project) = self.workspace.active_project() {
            let root = project.root.to_string_lossy();
            if let Some(relative) = relative_to_workspace_root(&path, &root) {
                return (relative, None);
            }
        }
        (path, task_run_id)
    }

    /// A terminal starting in `cwd` (empty for the host's default folder);
    /// its screen is kept under `snapshot_directory` when the host keeps one.
    pub(super) fn build_terminal_session(
        terminals: Rc<dyn ui_core::host::Terminals>,
        snapshot_directory: Option<&Path>,
        terminal_id: Uuid,
        cwd: &str,
        shell_settings: &::settings::ShellSettings,
        locale: Locale,
        cx: &mut Context<Self>,
    ) -> Entity<terminal_view::TerminalSession> {
        let launch = ui_core::host::PtySpec {
            cwd: cwd.to_owned(),
            executable: None,
            args: Vec::new(),
            environment: Vec::new(),
            columns: 0,
            rows: 0,
            login_shell: shell_settings.capture_login_env,
        };
        let snapshot_path =
            snapshot_directory.map(|directory| directory.join(format!("{terminal_id}.term")));
        cx.new(|cx| {
            terminal_view::TerminalSession::new(
                terminals,
                terminal_core::TerminalId(terminal_id),
                launch,
                snapshot_path,
                locale,
                cx,
            )
        })
    }

    pub(super) fn ensure_terminal_sessions(&mut self, cx: &mut Context<Self>) {
        let descriptors = self
            .workspace
            .layout
            .tabs()
            .into_iter()
            .filter_map(|tab| match &tab.kind {
                TabKind::Terminal { terminal_id, cwd } => Some((*terminal_id, cwd.clone())),
                _ => None,
            })
            .collect::<Vec<_>>();
        let live = descriptors
            .iter()
            .map(|(terminal_id, _)| *terminal_id)
            .collect::<HashSet<_>>();
        self.terminal_sessions
            .retain(|terminal_id, _| live.contains(terminal_id));
        for (terminal_id, cwd) in descriptors {
            if self.terminal_sessions.contains_key(&terminal_id) {
                continue;
            }
            let session = Self::build_terminal_session(
                self.host.clone(),
                self.terminal_snapshot_directory.as_deref(),
                terminal_id,
                &cwd,
                &self.settings_state.app_settings.shell,
                self.locale(),
                cx,
            );
            self.terminal_sessions.insert(terminal_id, session);
        }
    }

    pub(super) fn review_scope_uses_all_changes(&self, scope: backend_protocol::GitScope) -> bool {
        self.source_control_all_scopes
            .get(&scope)
            .copied()
            .unwrap_or(matches!(scope, backend_protocol::GitScope::Run(_)))
    }

    pub(super) fn ensure_review_commit_input(
        &mut self,
        scope: backend_protocol::GitScope,
        cx: &mut Context<Self>,
    ) -> Entity<PromptInput> {
        if let Some(input) = self.review_commit_inputs.get(&scope) {
            return input.clone();
        }
        let input = PromptInput::build(
            cx,
            format!("Commit message ({} to commit)", secondary_shortcut("Enter")),
        );
        let target = cx.entity();
        input.update(cx, |input, cx| {
            input.set_content(default_commit_message(self.local_now()), cx);
            input.set_on_submit(move |message, _window, cx| {
                let message = message.to_string();
                target.update(cx, |shell, cx| {
                    if !message.trim().is_empty() {
                        shell
                            .api
                            .request_review_action(scope, ReviewAction::Commit(message));
                        cx.notify();
                    }
                });
            });
        });
        self.review_commit_inputs.insert(scope, input.clone());
        input
    }

    pub(super) fn ensure_review_commit_focus_subscriptions(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let missing = self
            .review_commit_inputs
            .iter()
            .filter(|(scope, _)| !self.review_commit_focus_subscriptions.contains_key(*scope))
            .map(|(scope, input)| (*scope, input.clone()))
            .collect::<Vec<_>>();
        for (scope, input) in missing {
            let focus = input.read(cx).focus_handle();
            let subscription = cx.on_focus(&focus, window, move |shell, _window, cx| {
                let local_now = shell.local_now();
                input.update(cx, |input, cx| {
                    if refresh_default_commit_message(input.content()) {
                        input.set_content(default_commit_message(local_now), cx);
                    }
                });
            });
            self.review_commit_focus_subscriptions
                .insert(scope, subscription);
        }
    }

    pub(super) fn request_active_review_refresh(&mut self, cx: &mut Context<Self>) {
        let Some(scope) = self.active_review_scope() else {
            return;
        };
        self.ensure_review_commit_input(scope, cx);
        self.api
            .request_review_refresh(scope, crate::review_state::RefreshTrigger::Background);
        cx.notify();
    }

    pub(super) fn sync_workspace_git_runtime(&mut self) {
        let Some(scope) = self.active_review_scope() else {
            self.workspace.git = ::workspace::GitRuntime::default();
            return;
        };
        let Some(review) = self.review_store.state(scope) else {
            self.workspace.git = ::workspace::GitRuntime::default();
            return;
        };
        match review.load_state {
            ReviewLoadState::Idle => self.workspace.git = ::workspace::GitRuntime::default(),
            ReviewLoadState::Loading => {
                self.workspace.git = ::workspace::GitRuntime {
                    state: ::workspace::RefreshState::Refreshing,
                    ..::workspace::GitRuntime::default()
                };
            }
            ReviewLoadState::Failed => {
                self.workspace.git = ::workspace::GitRuntime {
                    state: ::workspace::RefreshState::Failed,
                    ..::workspace::GitRuntime::default()
                };
            }
            ReviewLoadState::Ready => {
                let branch = review
                    .snapshot
                    .status
                    .as_ref()
                    .and_then(|status| status.current_branch.clone())
                    .or_else(|| {
                        review
                            .snapshot
                            .decorated_tree
                            .as_ref()
                            .and_then(|tree| tree.current_branch.clone())
                    });
                let target_branch = review.snapshot.base_branch.clone();
                let diffs = if review.snapshot.all_diffs.is_empty() {
                    &review.snapshot.working_diffs
                } else {
                    &review.snapshot.all_diffs
                };
                let summary = ::workspace::DiffSummary {
                    files_changed: diffs.len().try_into().unwrap_or(u32::MAX),
                    additions: diffs
                        .iter()
                        .filter_map(|entry| entry.diff.additions)
                        .fold(0usize, usize::saturating_add)
                        .try_into()
                        .unwrap_or(u32::MAX),
                    deletions: diffs
                        .iter()
                        .filter_map(|entry| entry.diff.deletions)
                        .fold(0usize, usize::saturating_add)
                        .try_into()
                        .unwrap_or(u32::MAX),
                };
                self.workspace.git.apply(branch, target_branch, summary);
            }
        }
    }
}

fn refresh_default_commit_message(content: &str) -> bool {
    content.starts_with("backup:")
}

#[cfg(test)]
mod file_surface_tests {
    #[test]
    fn focusing_only_refreshes_the_default_backup_pattern() {
        assert!(super::refresh_default_commit_message("backup: yesterday"));
        assert!(!super::refresh_default_commit_message(
            "fix: retain user text"
        ));
    }
}
