//! Session input construction and cross-surface interaction orchestration.

use super::*;

impl ChroShell {
    pub(super) fn build_approval_other_input(
        approval_id: String,
        placeholder: &'static str,
        shell: Entity<Self>,
        cx: &mut Context<Self>,
    ) -> Entity<PromptInput> {
        let input = PromptInput::build(cx, placeholder);
        let boundary_shell = shell.clone();
        let boundary_id = approval_id.clone();
        let change_shell = shell.clone();
        let submit_shell = shell;
        let change_id = approval_id.clone();
        let submit_id = approval_id;
        input.update(cx, |input, _cx| {
            input.set_on_boundary_arrow(move |delta, selection, len, window, cx| {
                if !crate::approval_ui::question_arrow_leaves_text(selection, len, delta) {
                    return false;
                }
                boundary_shell.update(cx, |shell, cx| {
                    shell.move_from_approval_other(&boundary_id, delta, window, cx)
                })
            });
            input.set_on_change(move |value, _window, cx| {
                let value = value.to_string();
                change_shell.update(cx, |shell, cx| {
                    shell.set_question_approval_other(&change_id, value, cx);
                });
            });
            input.set_on_submit(move |value, _window, cx| {
                let value = value.to_string();
                submit_shell.update(cx, |shell, cx| {
                    shell.set_question_approval_other(&submit_id, value, cx);
                    shell.submit_question_other(&submit_id, cx);
                });
            });
        });
        input
    }

    pub(super) fn build_title_edit_input(
        task_id: TaskId,
        shell: Entity<Self>,
        cx: &mut Context<Self>,
    ) -> Entity<PromptInput> {
        let input = PromptInput::build(cx, "Session title");
        let change_shell = shell.clone();
        let submit_shell = shell;
        input.update(cx, |input, cx| {
            input.set_single_line(true);
            // The weight of the title it edits in place.
            input.set_font_weight(gpui::FontWeight::MEDIUM, cx);
            input.set_on_change(move |_value, _window, cx| {
                change_shell.update(cx, |shell, cx| {
                    if shell
                        .session_state
                        .title_save_errors
                        .remove(&task_id)
                        .is_some()
                    {
                        cx.notify();
                    }
                });
            });
            input.set_on_submit(move |value, _window, cx| {
                let value = value.to_string();
                submit_shell.update(cx, |shell, cx| {
                    shell.submit_title_edit(task_id, value, cx);
                });
            });
        });
        input
    }

    pub(super) fn ensure_title_edit_input(&mut self, task_id: TaskId, cx: &mut Context<Self>) {
        if self.session_state.title_edit_inputs.contains_key(&task_id) {
            return;
        }
        let input = Self::build_title_edit_input(task_id, cx.entity(), cx);
        self.session_state.title_edit_inputs.insert(task_id, input);
    }

    pub(super) fn build_conversation_find_input(
        tab_id: TabId,
        placeholder: &'static str,
        shell: Entity<Self>,
        cx: &mut Context<Self>,
    ) -> Entity<PromptInput> {
        let input = PromptInput::build(cx, placeholder);
        let change_shell = shell.clone();
        let submit_shell = shell;
        input.update(cx, |input, _cx| {
            input.set_single_line(true);
            input.set_submit_on_plain_enter(true);
            input.set_on_change(move |query, _window, cx| {
                let query = query.to_string();
                change_shell.update(cx, |shell, cx| {
                    shell.set_conversation_find_query(tab_id, query, cx);
                });
            });
            input.set_on_submit(move |_query, _window, cx| {
                submit_shell.update(cx, |shell, cx| {
                    shell.step_conversation_find(tab_id, 1, cx);
                });
            });
        });
        input
    }

    pub(super) fn ensure_conversation_find_input(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        self.conversation_views.ensure_find_state(tab_id);
        if self.conversation_views.has_find_input(tab_id) {
            return;
        }
        let input = Self::build_conversation_find_input(
            tab_id,
            self.text(T::ConversationFindPlaceholder),
            cx.entity(),
            cx,
        );
        self.conversation_views.insert_find_input(tab_id, input);
    }

    pub(super) fn task_for_ui(&self, task_id: TaskId) -> Option<backend_protocol::Task> {
        let mut task = self
            .session_state
            .backend_task(task_id)
            .cloned()
            .or_else(|| self.session_state.promoted_tasks.get(&task_id).cloned())
            .or_else(|| {
                self.session_state
                    .pending_task_rows
                    .values()
                    .find(|pending| pending.task.id == task_id)
                    .map(|pending| pending.task.clone())
            })?;
        if let Some(title) = self.session_state.title_overrides.get(&task_id) {
            task.title.clone_from(title);
        }
        Some(task)
    }

    /// Open a session referenced in a message the way the session list does.
    pub(in crate::shell) fn open_mentioned_session(
        &mut self,
        task_id: TaskId,
        cx: &mut Context<Self>,
    ) {
        if self.is_edge() {
            // Another session closes the panel; the same one keeps it.
            self.edge_open_session(task_id.to_string(), cx);
            return;
        }
        self.dismiss_sidebar_preview();
        let title = self
            .task_for_ui(task_id)
            .map(|task| task.title)
            .unwrap_or_default();
        self.open_session(task_id, title, cx);
    }

    pub(super) fn pending_task_route(&self, task_id: TaskId) -> Option<(TabId, bool)> {
        pending_task_targets(
            &self.session_state.backend_tasks,
            &self.session_state.pending_task_rows,
        )
        .into_iter()
        .find_map(|(tab_id, target_id)| {
            if target_id != task_id {
                return None;
            }
            let overlay = self.session_state.pending_task_rows.get(&tab_id)?;
            let unresolved_temporary = overlay.started_without_task && target_id == overlay.task.id;
            Some((tab_id, unresolved_temporary))
        })
    }

    pub(super) fn begin_pending_task_overlay(
        &mut self,
        tab_id: TabId,
        task_id: Option<TaskId>,
        project_id: Option<backend_protocol::ProjectId>,
        prompt: String,
    ) {
        let timestamp = self.utc_now();
        if let Some(task_id) = task_id {
            let Some(mut task) = self.task_for_ui(task_id) else {
                return;
            };
            task.active_session_id.get_or_insert(tab_id.as_uuid());
            task.updated_at = task.updated_at.max(timestamp);
            self.session_state.pending_task_rows.insert(
                tab_id,
                PendingTaskOverlay {
                    task,
                    known_task_ids: HashSet::new(),
                    started_without_task: false,
                    submitted_at: timestamp,
                    run_id: None,
                },
            );
            return;
        }
        let Some(project_id) = project_id else {
            return;
        };
        let known_task_ids = self
            .session_state
            .backend_tasks
            .iter()
            .filter(|task| task.project_id == project_id)
            .map(|task| task.id)
            .collect();
        self.session_state.pending_task_rows.insert(
            tab_id,
            PendingTaskOverlay {
                task: optimistic_new_task_row(
                    tab_id,
                    project_id,
                    derive_pending_task_title(&prompt),
                    timestamp,
                ),
                known_task_ids,
                started_without_task: true,
                submitted_at: timestamp,
                run_id: None,
            },
        );
    }

    /// Bring a session to the front and start editing its title. Bringing a
    /// tab forward hands the keyboard back once the layout settles, so the
    /// edit starts after that.
    pub(super) fn rename_session(&mut self, task_id: TaskId, cx: &mut Context<Self>) {
        let Some(task) = self.task_for_ui(task_id) else {
            return;
        };
        self.open_session(task_id, task.title, cx);
        let shell = cx.entity();
        let window_handle = self.window_handle;
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_view, window, app| {
                shell.update(app, |shell, cx| shell.begin_title_edit(task_id, window, cx));
            });
        });
    }

    pub(super) fn begin_title_edit(
        &mut self,
        task_id: TaskId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session_state.title_saves.contains_key(&task_id) {
            return;
        }
        self.ensure_title_edit_input(task_id, cx);
        let title = self
            .task_for_ui(task_id)
            .map(|task| task.title.clone())
            .unwrap_or_default();
        let Some(input) = self.session_state.title_edit_inputs.get(&task_id).cloned() else {
            return;
        };
        input.update(cx, |input, cx| {
            input.set_content(title, cx);
        });
        input.read(cx).focus_handle().focus(window, cx);
        input.update(cx, |input, cx| input.select_all_content(cx));
        let focus = input.read(cx).focus_handle();
        let subscription = cx.on_focus_out(&focus, window, move |shell, _event, _window, cx| {
            if shell.session_state.title_editing != Some(task_id)
                || shell.session_state.title_saves.contains_key(&task_id)
            {
                return;
            }
            let Some(input) = shell.session_state.title_edit_inputs.get(&task_id) else {
                return;
            };
            let value = input.read(cx).content().to_string();
            shell.submit_title_edit(task_id, value, cx);
        });
        self.session_state
            .title_focus_out_subscriptions
            .insert(task_id, subscription);
        self.session_state.title_editing = Some(task_id);
        self.session_state.title_save_errors.remove(&task_id);
        cx.notify();
    }

    pub(super) fn cancel_title_edit(
        &mut self,
        task_id: TaskId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session_state.title_saves.contains_key(&task_id) {
            return;
        }
        self.session_state.title_editing = None;
        self.session_state.title_save_errors.remove(&task_id);
        self.restore_focus(window, cx);
        cx.notify();
    }

    pub(super) fn submit_title_edit(
        &mut self,
        task_id: TaskId,
        value: String,
        cx: &mut Context<Self>,
    ) {
        if self.session_state.title_saves.contains_key(&task_id) {
            return;
        }
        let title = value.trim().to_string();
        let unchanged = self
            .task_for_ui(task_id)
            .is_some_and(|task| task.title == title);
        if title.is_empty() || unchanged {
            self.session_state.title_editing = None;
            self.session_state.title_save_errors.remove(&task_id);
            cx.notify();
            return;
        }
        self.session_state
            .title_saves
            .insert(task_id, title.clone());
        self.session_state.title_save_errors.remove(&task_id);
        self.api.request_task_title_change(task_id, title);
        cx.notify();
    }

    pub(super) fn build_branch_search(
        tab_id: TabId,
        shell: Entity<Self>,
        placeholder: &'static str,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        let input = crate::input_chrome::build_text_input(cx, placeholder);
        let change_target = shell.clone();
        let submit_target = shell;
        input.update(cx, |input, _cx| {
            input.set_bare(true);
            input.set_on_change(move |query, _window, cx| {
                let query = query.to_string();
                change_target.update(cx, |shell, cx| {
                    if let Some(state) = shell.execution_options.get_mut(&tab_id) {
                        state.branch_query = query;
                    }
                    if let Some(menu) = shell.execution_menu.as_mut() {
                        if menu.tab_id == tab_id {
                            menu.active_index = 0;
                            cx.notify();
                        }
                    }
                });
            });
            input.set_on_submit(move |query, window, cx| {
                let query = query.to_string();
                submit_target.update(cx, |shell, cx| {
                    if let Some(state) = shell.execution_options.get_mut(&tab_id) {
                        state.branch_query = query;
                    }
                    if let Some(menu) = shell.execution_menu.filter(|menu| menu.tab_id == tab_id) {
                        shell.select_active_execution_item(menu, window, cx);
                    }
                });
            });
        });
        input
    }

    pub(super) fn ensure_branch_search_input(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        if self.branch_search_inputs.contains_key(&tab_id) {
            return;
        }
        let input = Self::build_branch_search(
            tab_id,
            cx.entity(),
            self.text(T::BranchSelectorSearchPlaceholder),
            cx,
        );
        self.branch_search_inputs.insert(tab_id, input);
    }

    pub(super) fn build_runtime_model_search(
        tab_id: TabId,
        shell: Entity<Self>,
        placeholder: &'static str,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        let input = crate::input_chrome::build_text_input(cx, placeholder);
        let change_target = shell.clone();
        let submit_target = shell;
        input.update(cx, |input, _cx| {
            input.set_bare(true);
            input.set_on_change(move |query, _window, cx| {
                let query = query.to_string();
                change_target.update(cx, |shell, cx| {
                    shell.runtime_model_queries.insert(tab_id, query);
                    shell.highlight_first_runtime_menu_row(tab_id, cx);
                });
            });
            input.set_on_submit(move |query, window, cx| {
                let query = query.to_string();
                submit_target.update(cx, |shell, cx| {
                    shell.runtime_model_queries.insert(tab_id, query);
                    shell.activate_first_runtime_model(tab_id, window, cx);
                });
            });
        });
        input
    }

    pub(super) fn ensure_runtime_model_search_input(
        &mut self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) {
        if self.runtime_model_search_inputs.contains_key(&tab_id) {
            return;
        }
        let input = Self::build_runtime_model_search(
            tab_id,
            cx.entity(),
            self.text(T::ModelSelectorSearchPlaceholder),
            cx,
        );
        self.runtime_model_search_inputs.insert(tab_id, input);
        self.runtime_model_queries.entry(tab_id).or_default();
    }

    pub(super) fn ensure_composer(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        self.conversation_views.ensure_follow_bottom(tab_id);
        let conversation_rows = self.conversation_total_rows(tab_id, cx);
        self.sync_conversation_list_state(tab_id, conversation_rows, false);
        self.ensure_conversation_find_input(tab_id, cx);
        self.ensure_branch_search_input(tab_id, cx);
        self.ensure_runtime_model_search_input(tab_id, cx);
        if self.composers.contains_key(&tab_id) {
            return;
        }
        let composer =
            Self::build_composer(tab_id, cx.entity(), self.host.clone(), self.locale(), cx);
        if self.drafts_hydrated {
            if let Some(draft) = self.stored_draft(tab_id) {
                let text = draft.text_content();
                let atoms = Self::composer_inline_atoms(&draft);
                self.composer_drafts.insert(tab_id, draft);
                composer.update(cx, |input, cx| {
                    input.set_content(text, cx);
                    input.set_inline_atoms(atoms, cx);
                });
            }
        }
        self.composers.insert(tab_id, composer);
    }

    pub(super) fn composer_inline_atoms(draft: &StoredPromptDraft) -> Vec<PromptInlineAtom> {
        let mut text_offset = 0;
        draft
            .prompt
            .iter()
            .enumerate()
            .filter_map(|(part_index, part)| match part {
                PromptPart::Text { content, .. } => {
                    text_offset += content.len();
                    None
                }
                PromptPart::File { content, .. }
                | PromptPart::Session { content, .. }
                | PromptPart::Annotations { content, .. } => Some(PromptInlineAtom {
                    id: part_index,
                    text_offset,
                    label: content.clone().into(),
                    payload: serde_json::to_string(part).unwrap_or_default().into(),
                    tooltip: match part {
                        PromptPart::Annotations { page, .. } => Some(page.tooltip_content().into()),
                        PromptPart::Session { title, task_id, .. } => Some(
                            title
                                .as_deref()
                                .filter(|title| !title.trim().is_empty())
                                .unwrap_or(task_id)
                                .to_string()
                                .into(),
                        ),
                        _ => None,
                    },
                    foreground: p::blue().into(),
                    background: p::primary_alpha(0.1).into(),
                }),
                PromptPart::Skill { content, .. } => Some(PromptInlineAtom {
                    id: part_index,
                    text_offset,
                    label: content.clone().into(),
                    payload: serde_json::to_string(part).unwrap_or_default().into(),
                    tooltip: None,
                    foreground: p::added().into(),
                    background: p::success_alpha(0.1).into(),
                }),
            })
            .collect()
    }

    pub(super) fn stored_draft(&self, tab_id: TabId) -> Option<StoredPromptDraft> {
        self.composer_drafts.get(&tab_id).cloned().or_else(|| {
            self.draft_ui_state
                .get(&storage_key(tab_id))
                .and_then(StoredPromptDraft::from_value)
        })
    }

    pub(super) fn hydrate_composer_drafts(
        &mut self,
        ui_state: serde_json::Map<String, serde_json::Value>,
        cx: &mut Context<Self>,
    ) {
        if self.drafts_hydrated {
            return;
        }
        if cfg!(debug_assertions) {
            self.settings_state.feature_flags_panel.dev_overrides =
                crate::settings_policy::read_dev_flag_overrides(
                    ui_state.get(crate::settings_policy::DEV_FLAG_OVERRIDES_KEY),
                );
        }
        let stored_open_projects = crate::open_projects::read(&ui_state);
        let merged_open_projects = crate::open_projects::hydrate(
            &stored_open_projects,
            &self.session_state.open_project_tabs,
        );
        let persist_merged_open_projects = merged_open_projects != stored_open_projects;
        self.session_state.open_project_tabs = merged_open_projects;
        self.migrate_original_workspace_ui(&ui_state, &stored_open_projects, cx);
        self.open_in_app = crate::open_in::read(&ui_state, self.platform());
        self.source_control_tree_mode = source_control_tree_mode(&ui_state);
        self.hydrate_file_tree_expansions(&ui_state);
        self.file_search_history = ui_state
            .get(crate::files_state::SEARCH_HISTORY_KEY)
            .and_then(|value| value.as_array())
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|entry| entry.as_str())
                    .map(str::to_string)
                    .take(crate::files_state::SEARCH_HISTORY_LIMIT)
                    .collect()
            })
            .unwrap_or_default();
        self.draft_ui_state = ui_state;
        self.hydrate_onboarding(cx);
        if persist_merged_open_projects {
            let value = serde_json::to_value(&self.session_state.open_project_tabs)
                .expect("open project tabs are serializable");
            self.draft_ui_state
                .insert(crate::open_projects::STORAGE_KEY.into(), value.clone());
            self.api
                .set_ui_value(crate::open_projects::STORAGE_KEY.into(), Some(value));
        }

        let composers = self
            .composers
            .iter()
            .map(|(tab_id, composer)| (*tab_id, composer.clone()))
            .collect::<Vec<_>>();
        let mut locally_changed = Vec::new();
        let mut restored_inputs = Vec::new();
        for (tab_id, composer) in &composers {
            let content = composer.read(cx).content().to_string();
            if self.changed_before_draft_hydration.contains(tab_id) || !content.is_empty() {
                locally_changed.push((*tab_id, content));
                continue;
            }
            if let Some(draft) = self.stored_draft(*tab_id) {
                let text = draft.text_content();
                let atoms = Self::composer_inline_atoms(&draft);
                self.composer_drafts.insert(*tab_id, draft);
                restored_inputs.push((composer.clone(), text, atoms));
            }
        }

        self.drafts_hydrated = true;
        self.admit_session_projects();
        for (tab_id, content) in locally_changed {
            self.persist_composer_text(tab_id, &content);
        }
        self.changed_before_draft_hydration.clear();
        // `apply_ui_feed` itself runs inside a shell entity update. Apply
        // restored text only after that parent update has completed so GPUI
        // never needs to mutate a child input across an active entity borrow.
        if !restored_inputs.is_empty() {
            cx.defer(move |cx| {
                for (composer, text, atoms) in restored_inputs {
                    composer.update(cx, |input, cx| {
                        input.set_content(text, cx);
                        input.set_inline_atoms(atoms, cx);
                    });
                }
            });
        }
    }

    pub(super) fn migrate_original_workspace_ui(
        &mut self,
        ui_state: &serde_json::Map<String, serde_json::Value>,
        stored_open_projects: &[crate::open_projects::OpenProjectTab],
        cx: &mut Context<Self>,
    ) {
        if !self.original_workspace_ui_migration_pending {
            return;
        }
        let mut project_paths = std::collections::BTreeMap::new();
        for project in &self.session_state.backend_projects {
            if !project.git_repo_path.trim().is_empty() {
                project_paths.insert(project.id.to_string(), project.git_repo_path.clone());
            }
        }
        for project in stored_open_projects {
            if let Some(path) = project
                .workspace_path
                .as_deref()
                .filter(|path| !path.trim().is_empty())
            {
                project_paths
                    .entry(project.id.clone())
                    .or_insert_with(|| path.to_string());
            }
        }

        let migration =
            ::workspace::migrate_original_ui_state(ui_state, &project_paths, &self.workspace_ui);
        self.original_workspace_ui_migration_pending = false;
        for warning in &migration.warnings {
            tracing::warn!(target: "migration", %warning, "original workspace UI import warning");
        }
        if !migration.changed() {
            return;
        }
        self.workspace_ui = migration.state;
        if let Some(layout) = self.workspace_ui.layouts.get(&self.project_persistence_key) {
            self.workspace.layout = layout.clone();
        }
        self.workspace.chrome = self.workspace_ui.chrome.clone();
        self.workspace_ui_writer
            .import_missing(self.workspace_ui.clone());
        self.prune_closed_tab_state();
        self.show_toast(
            format!(
                "Imported {} workspace layout{} from the previous Chro installation",
                migration.migrated_layouts,
                if migration.migrated_layouts == 1 {
                    ""
                } else {
                    "s"
                }
            ),
            false,
            cx,
        );
    }

    pub(super) fn on_composer_document_change(
        &mut self,
        tab_id: TabId,
        text: String,
        atoms: Vec<PromptInlineAtom>,
        cursor: usize,
        cx: &mut Context<Self>,
    ) {
        if !self.drafts_hydrated {
            self.changed_before_draft_hydration.insert(tab_id);
        } else {
            let parts = atoms
                .into_iter()
                .filter_map(|atom| {
                    serde_json::from_str::<PromptPart>(&atom.payload)
                        .ok()
                        .filter(|part| !matches!(part, PromptPart::Text { .. }))
                        .map(|part| (atom.text_offset, part))
                })
                .collect();
            let draft = StoredPromptDraft::from_text_and_anchored_parts(
                text.clone(),
                parts,
                self.now_millis(),
            );
            self.save_composer_draft(tab_id, draft);
        }
        self.update_composer_popover(tab_id, &text, cursor, cx);
    }

    pub(super) fn persist_composer_text(&mut self, tab_id: TabId, text: &str) {
        let mut draft = self
            .stored_draft(tab_id)
            .unwrap_or_else(|| StoredPromptDraft::plain_text("", self.now_millis()));
        draft.set_text_content(text, self.now_millis());
        self.save_composer_draft(tab_id, draft);
    }

    /// Moves one composer's draft (text, inline attachments, and images) to
    /// another composer, leaving the source empty.
    pub(super) fn move_composer_draft(&mut self, from: TabId, to: TabId, cx: &mut Context<Self>) {
        if let Some(images) = self.image_uploads.remove(&from) {
            self.image_uploads.entry(to).or_default().extend(images);
        }
        let Some(draft) = self.stored_draft(from).filter(|draft| !draft.is_empty()) else {
            return;
        };
        self.save_composer_draft(from, StoredPromptDraft::plain_text("", self.now_millis()));
        if let Some(input) = self.composers.get(&from) {
            input.update(cx, |input, cx| {
                input.set_content("", cx);
                input.set_inline_atoms(Vec::new(), cx);
            });
        }
        let text = draft.text_content();
        let atoms = Self::composer_inline_atoms(&draft);
        self.save_composer_draft(to, draft);
        if let Some(input) = self.composers.get(&to) {
            input.update(cx, |input, cx| {
                input.set_content(text, cx);
                input.set_inline_atoms(atoms, cx);
            });
        }
    }

    pub(super) fn save_composer_draft(&mut self, tab_id: TabId, draft: StoredPromptDraft) {
        let key = storage_key(tab_id);
        if draft.is_empty() {
            self.composer_drafts.remove(&tab_id);
            self.draft_ui_state.remove(&key);
            self.api.set_ui_value(key, None);
            return;
        }
        let value = serde_json::to_value(&draft).expect("prompt draft is serializable");
        self.composer_drafts.insert(tab_id, draft);
        self.draft_ui_state.insert(key.clone(), value.clone());
        self.api.set_ui_value(key, Some(value));
    }

    pub(super) fn update_composer_popover(
        &mut self,
        tab_id: TabId,
        text: &str,
        cursor: usize,
        cx: &mut Context<Self>,
    ) {
        let Some((kind, query, trigger_range)) = composer_trigger_at(text, cursor) else {
            if self.composer_popovers.remove(&tab_id).is_some() {
                cx.notify();
            }
            return;
        };
        self.runtime_menu = None;
        self.composer_tools_menu = None;
        self.execution_menu = None;

        let previous = self.composer_popovers.remove(&tab_id);
        let reopened = previous.as_ref().is_none_or(|state| state.kind != kind);
        let generation = previous
            .as_ref()
            .map_or(1, |state| state.generation.wrapping_add(1));
        let mut state = if let Some(mut state) = previous.filter(|state| state.kind == kind) {
            if state.query != query {
                state.files.clear();
            }
            state.query = query.clone();
            state.trigger_range = Some(trigger_range.clone());
            state.active_index = 0;
            state.generation = generation;
            state.error = None;
            state
        } else {
            ComposerPopoverState {
                kind,
                query: query.clone(),
                setting_filter: String::new(),
                trigger_range: Some(trigger_range),
                view: if kind == ComposerSuggestionKind::At {
                    ComposerPopoverView::Categories
                } else {
                    ComposerPopoverView::Skills
                },
                active_index: 0,
                generation,
                loading: false,
                skills: Vec::new(),
                files: Vec::new(),
                error: None,
                replace_trigger: true,
            }
        };
        state.replace_trigger = true;

        // Slash filtering is local after the list has loaded. The @ popover
        // also searches project files, so every debounced query needs a new
        // backend request. Skills are fetched once per opening and stale file
        // generations are still allowed to populate that shared cache.
        let should_request = kind == ComposerSuggestionKind::At
            || reopened
            || (kind == ComposerSuggestionKind::Skill && state.skills.is_empty());
        let load_skills = state.skills.is_empty();
        state.loading = should_request;
        self.composer_popovers.insert(tab_id, state);
        if !should_request {
            cx.notify();
            return;
        }

        let (project_id, workspace_path) = self.composer_project_context(tab_id);
        let delay = if kind == ComposerSuggestionKind::Skill {
            120
        } else {
            150
        };
        let api = self.api.clone();
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(delay))
                .await;
            let still_current = shell
                .read_with(cx, |shell, _| {
                    shell.composer_popovers.get(&tab_id).is_some_and(|state| {
                        state.kind == kind && state.generation == generation && state.query == query
                    })
                })
                .unwrap_or(false);
            if still_current {
                api.request_composer_suggestions(ComposerSuggestionRequest {
                    tab_id: tab_id.as_uuid(),
                    generation,
                    kind,
                    query,
                    project_id,
                    workspace_path,
                    load_skills,
                });
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn open_composer_context_category(
        &mut self,
        tab_id: TabId,
        view: ComposerPopoverView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self
            .composer_popovers
            .get(&tab_id)
            .map_or(1, |state| state.generation.wrapping_add(1));
        self.composer_tools_menu = None;
        self.composer_popovers.insert(
            tab_id,
            ComposerPopoverState {
                kind: ComposerSuggestionKind::At,
                query: String::new(),
                setting_filter: String::new(),
                trigger_range: None,
                view,
                active_index: 0,
                generation,
                loading: true,
                skills: Vec::new(),
                files: Vec::new(),
                error: None,
                replace_trigger: false,
            },
        );
        let (project_id, workspace_path) = self.composer_project_context(tab_id);
        self.api
            .request_composer_suggestions(ComposerSuggestionRequest {
                tab_id: tab_id.as_uuid(),
                generation,
                kind: ComposerSuggestionKind::At,
                query: String::new(),
                project_id,
                workspace_path,
                load_skills: matches!(view, ComposerPopoverView::Skills),
            });
        if let Some(composer) = self.composers.get(&tab_id) {
            composer.read(cx).focus_handle().focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn composer_project_context(
        &self,
        tab_id: TabId,
    ) -> (Option<backend_protocol::ProjectId>, Option<String>) {
        let task_project_id = self.surface_tab(tab_id).and_then(|tab| match tab.kind {
            TabKind::Session {
                task_id: Some(task_id),
                ..
            } => self
                .session_state
                .backend_task(task_id)
                .map(|task| task.project_id),
            _ => None,
        });
        let card_project_id = self.card_surface(tab_id).and_then(|s| match s.target {
            SessionCardTarget::NewSession(id) => Some(id),
            _ => None,
        });
        resolve_composer_destination(
            task_project_id.or(card_project_id),
            self.execution_options.get(&tab_id),
            self.active_project_destination(),
            &self.session_state.backend_projects,
        )
    }

    pub(super) fn sync_execution_options(&mut self, cx: &mut Context<Self>) {
        let tabs = self
            .surface_tabs()
            .into_iter()
            .filter(|tab| matches!(tab.kind, TabKind::Overview | TabKind::Session { .. }))
            .map(|tab| tab.id)
            .collect::<Vec<_>>();

        for tab_id in tabs {
            self.ensure_branch_search_input(tab_id, cx);
            self.ensure_runtime_model_search_input(tab_id, cx);
            let (project_id, workspace_path) = self.composer_project_context(tab_id);
            // `composer_project_context` always carries a path for skill/file
            // lookup. Execution options use it only as the fallback identity
            // before the backend project row has been ensured; otherwise the
            // route project id is the stable identity, as in the original hook.
            let project_path = project_id.is_none().then_some(workspace_path).flatten();
            let is_general = project_id.is_some_and(|project_id| {
                self.session_state
                    .backend_projects
                    .iter()
                    .find(|project| project.id == project_id)
                    .is_some_and(|project| project.is_general)
            });
            if self.execution_options.get(&tab_id).is_some_and(|state| {
                state.project_id == project_id && state.project_path == project_path
            }) {
                continue;
            }

            let generation = self
                .execution_options
                .get(&tab_id)
                .map_or(1, |state| state.generation.wrapping_add(1));
            self.cloud.locations.remove(&tab_id);
            self.execution_options.insert(
                tab_id,
                ExecutionOptionsState {
                    project_id,
                    project_path: project_path.clone(),
                    generation,
                    use_worktree: true,
                    is_repository: !is_general,
                    base_branch: None,
                    branches: Vec::new(),
                    branch_query: String::new(),
                    loading: (project_id.is_some() || project_path.is_some()) && !is_general,
                    error: None,
                },
            );
            if !is_general && (project_id.is_some() || project_path.is_some()) {
                tracing::debug!(target: "execution-options", %tab_id, generation, project = ?project_id, path = ?project_path, "requesting project branches");
                self.api.request_project_branches(ProjectBranchesRequest {
                    initialize_git: false,
                    tab_id: tab_id.as_uuid(),
                    generation,
                    project_id,
                    workspace_path: project_path,
                });
            }
        }
    }

    pub(super) fn apply_project_branches_result(&mut self, result: ProjectBranchesResult) {
        let tab_id = TabId(result.tab_id);
        let Some(state) = self.execution_options.get_mut(&tab_id) else {
            return;
        };
        if state.generation != result.generation
            || state.project_id.is_some()
                && result.project_id.is_some()
                && state.project_id != result.project_id
        {
            tracing::debug!(target: "execution-options", %tab_id, state_generation = state.generation, result_generation = result.generation, state_project = ?state.project_id, result_project = ?result.project_id, "ignoring stale project branches");
            return;
        }
        tracing::debug!(target: "execution-options", %tab_id, generation = result.generation, project = ?result.project_id, ok = result.result.is_ok(), "applying project branches");
        if let Some(project_id) = result.project_id {
            state.project_id = Some(project_id);
            state.project_path = None;
        }
        state.loading = false;
        match result.result {
            Ok(response) => {
                state.is_repository = response.is_repository;
                state.error = None;
                if !response.is_repository {
                    state.use_worktree = false;
                    state.base_branch = None;
                    state.branches.clear();
                    return;
                }
                let branches = response
                    .branches
                    .into_iter()
                    .filter(|branch| !branch.is_remote)
                    .collect::<Vec<_>>();
                let previous = state.base_branch.clone();
                state.base_branch = if previous
                    .as_ref()
                    .is_some_and(|previous| branches.iter().any(|branch| &branch.name == previous))
                {
                    previous
                } else {
                    branches
                        .iter()
                        .find(|branch| branch.is_current)
                        .map(|branch| branch.name.clone())
                        .or(previous)
                };
                state.branches = branches;
            }
            Err(error) => {
                // The original leaves repository mode enabled on a transient
                // fetch failure and only clears the candidate list.
                state.branches.clear();
                state.error = Some(error);
            }
        }
    }

    pub(super) fn filtered_execution_branches(&self, tab_id: TabId) -> Vec<BranchInfo> {
        let query = self
            .execution_options
            .get(&tab_id)
            .map(|state| state.branch_query.trim().to_lowercase())
            .unwrap_or_default();
        self.execution_options
            .get(&tab_id)
            .map(|state| {
                state
                    .branches
                    .iter()
                    .filter(|branch| {
                        query.is_empty() || branch.name.to_lowercase().contains(&query)
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn open_execution_menu(
        &mut self,
        tab_id: TabId,
        view: ExecutionMenuView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .execution_menu
            .is_some_and(|menu| menu.tab_id == tab_id && menu.view == view)
        {
            self.execution_menu = None;
            if let Some(composer) = self.composers.get(&tab_id) {
                composer.read(cx).focus_handle().focus(window, cx);
            }
            cx.notify();
            return;
        }
        let active_index = match view {
            ExecutionMenuView::Project => {
                let current = self
                    .execution_options
                    .get(&tab_id)
                    .and_then(|state| state.project_id);
                self.filtered_project_choices(tab_id)
                    .iter()
                    .position(|project| Some(*project) == current)
                    .unwrap_or(0)
            }
            ExecutionMenuView::Branch => 0,
            ExecutionMenuView::Mode => {
                self.execution_options
                    .get(&tab_id)
                    .is_some_and(|state| !state.use_worktree) as usize
            }
            ExecutionMenuView::Location => {
                // Opening the picker probes the hosts again.
                if self.remote_hosts_enabled() {
                    self.reload_remote_hosts();
                }
                let current = self.cloud_submission_location(tab_id).unwrap_or_default();
                self.new_session_location_options(tab_id)
                    .iter()
                    .position(|option| option.location == current)
                    .unwrap_or(0)
            }
        };
        let placeholder = self.text(match view {
            ExecutionMenuView::Project => T::Projects,
            ExecutionMenuView::Branch => T::BranchSelectorSearchPlaceholder,
            ExecutionMenuView::Mode => T::ExecutionEnvironmentSearch,
            ExecutionMenuView::Location => T::CloudWorkIn,
        });
        let search = Self::build_branch_search(tab_id, cx.entity(), placeholder, cx);
        self.branch_search_inputs.insert(tab_id, search);
        self.execution_menu = Some(ExecutionMenuState {
            tab_id,
            view,
            active_index,
        });
        self.runtime_menu = None;
        self.composer_tools_menu = None;
        self.references_popover = None;
        self.composer_popovers.remove(&tab_id);
        {
            if let Some(state) = self.execution_options.get_mut(&tab_id) {
                state.branch_query.clear();
            }
            if let Some(input) = self.branch_search_inputs.get(&tab_id) {
                input.update(cx, |input, cx| input.set_content("", cx));
                let input = input.clone();
                // The search field enters the element tree because of this
                // same click. Focus after the render pass so the trigger's
                // default click focus cannot restore the composer underneath.
                window.defer(cx, move |window, cx| {
                    input.read(cx).focus_handle().focus(window, cx);
                });
            }
        }
        cx.notify();
    }

    /// How many rows the open execution picker shows.
    pub(super) fn execution_menu_item_count(&self, menu: ExecutionMenuState) -> usize {
        match menu.view {
            ExecutionMenuView::Project => self.filtered_project_choices(menu.tab_id).len(),
            ExecutionMenuView::Branch => self.filtered_execution_branches(menu.tab_id).len(),
            ExecutionMenuView::Mode => self.filtered_execution_modes(menu.tab_id).len(),
            ExecutionMenuView::Location => self.filtered_location_options(menu.tab_id).len(),
        }
    }

    /// Chooses the open execution picker's active row.
    pub(super) fn select_active_execution_item(
        &mut self,
        menu: ExecutionMenuState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match menu.view {
            ExecutionMenuView::Project => {
                if let Some(project) = self
                    .filtered_project_choices(menu.tab_id)
                    .get(menu.active_index)
                    .copied()
                {
                    self.retarget_new_session_card(menu.tab_id, project, window, cx);
                }
            }
            ExecutionMenuView::Branch => {
                self.select_active_execution_branch(menu.tab_id, window, cx)
            }
            ExecutionMenuView::Mode => self.select_active_execution_mode(menu.tab_id, window, cx),
            ExecutionMenuView::Location => self.select_active_location(menu.tab_id, window, cx),
        }
    }

    /// Whether this composer's surface has no project heading and so offers
    /// the project in its tray: a new-session card.
    pub(super) fn composer_picks_project(&self, tab_id: TabId) -> bool {
        self.card_surface(tab_id)
            .is_some_and(|surface| matches!(surface.target, SessionCardTarget::NewSession(_)))
    }

    /// The new-session tray this composer shows, if any.
    pub(super) fn execution_tray(&self, tab_id: TabId) -> Option<ExecutionTrayKind> {
        let state = self.execution_options.get(&tab_id)?;
        let project_id = state.project_id?;
        execution_tray_kind(ExecutionTrayInput {
            new_session: self.surface_tab(tab_id).is_some_and(|tab| {
                matches!(
                    tab.kind,
                    TabKind::Overview | TabKind::Session { task_id: None, .. }
                )
            }),
            pending: self.pending_optimistic_entry(tab_id, &[]).is_some(),
            general: self
                .session_state
                .backend_projects
                .iter()
                .any(|project| project.id == project_id && project.is_general),
            repository: state.is_repository,
            picks_project: self.composer_picks_project(tab_id),
        })
    }

    /// The project picker's rows for the open search query.
    pub(super) fn filtered_project_choices(
        &self,
        tab_id: TabId,
    ) -> Vec<backend_protocol::ProjectId> {
        let query = self
            .execution_options
            .get(&tab_id)
            .map(|state| state.branch_query.as_str())
            .unwrap_or_default();
        let general = self
            .session_state
            .backend_projects
            .iter()
            .find(|project| project.is_general)
            .map(|project| project.id);
        crate::open_projects::choices(general, &self.session_state.open_project_tabs, query)
    }

    pub(super) fn filtered_execution_modes(&self, tab_id: TabId) -> Vec<(bool, &'static str)> {
        let query = self
            .execution_options
            .get(&tab_id)
            .map(|state| state.branch_query.as_str())
            .unwrap_or_default();
        polish::execution_modes(query, self.locale())
    }

    pub(super) fn select_active_execution_mode(
        &mut self,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.execution_menu else {
            return;
        };
        if let Some((mode, _)) = self
            .filtered_execution_modes(tab_id)
            .get(menu.active_index)
            .copied()
        {
            self.set_execution_mode(tab_id, mode, window, cx);
        }
    }

    pub(super) fn select_active_execution_branch(
        &mut self,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self
            .execution_menu
            .filter(|menu| menu.tab_id == tab_id && menu.view == ExecutionMenuView::Branch)
        else {
            return;
        };
        let branches = self.filtered_execution_branches(tab_id);
        let Some(branch) = branches.get(menu.active_index.min(branches.len().saturating_sub(1)))
        else {
            return;
        };
        if let Some(state) = self.execution_options.get_mut(&tab_id) {
            state.base_branch = Some(branch.name.clone());
        }
        self.execution_menu = None;
        if let Some(composer) = self.composers.get(&tab_id) {
            composer.read(cx).focus_handle().focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn set_execution_mode(
        &mut self,
        tab_id: TabId,
        use_worktree: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(state) = self.execution_options.get_mut(&tab_id) {
            state.use_worktree = use_worktree;
        }
        self.execution_menu = None;
        if let Some(composer) = self.composers.get(&tab_id) {
            composer.read(cx).focus_handle().focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn execution_payload(&self, tab_id: TabId) -> (Option<bool>, Option<String>) {
        self.execution_options.get(&tab_id).map_or(
            (Some(true), None),
            ExecutionOptionsState::submission_payload,
        )
    }

    pub(super) fn apply_composer_suggestion_result(
        &mut self,
        result: crate::services::ComposerSuggestionResult,
    ) {
        let tab_id = TabId(result.tab_id);
        let Some(state) = self.composer_popovers.get_mut(&tab_id) else {
            return;
        };
        if state.kind != result.kind {
            return;
        }

        let is_current = state.generation == result.generation;
        match result.result {
            Ok(content) => {
                // `listSkills` is tied to opening the popover, not its search
                // query. Keep it even if a newer file-search generation won.
                if let Some(skills) = content.skills {
                    state.skills = skills;
                }
                if is_current {
                    state.files = content.files;
                    state.loading = false;
                    state.error = content.error;
                }
            }
            Err(error) if is_current => {
                state.loading = false;
                state.error = Some(error);
                state.files.clear();
            }
            Err(_) => {}
        }
    }
}

#[cfg(test)]
mod rename_tests {
    use std::{collections::HashSet, rc::Rc};

    use super::*;
    use crate::shell::optimistic_new_task_row;
    use crate::shell::test_host::{open_fixture_project, open_window};

    /// Publishes sessions in the fixture project, as the task feed would.
    fn publish_sessions(
        shell: &Entity<ChroShell>,
        project_id: backend_protocol::ProjectId,
        titles: &[&str],
        cx: &mut gpui::VisualTestContext,
    ) -> Vec<TaskId> {
        let ids = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let tasks = titles
                    .iter()
                    .enumerate()
                    .map(|(index, title)| {
                        optimistic_new_task_row(
                            TabId(Uuid::from_u128(900 + index as u128)),
                            project_id,
                            (*title).to_owned(),
                            chrono::Utc::now(),
                        )
                    })
                    .collect::<Vec<_>>();
                let ids = tasks.iter().map(|task| task.id).collect();
                shell.api.publish_tasks(tasks.clone());
                shell.session_state.set_backend_tasks(tasks);
                cx.notify();
                ids
            })
        });
        cx.run_until_parked();
        ids
    }

    fn session_tab(shell: &ChroShell, task_id: TaskId) -> Option<(PaneId, TabId)> {
        shell
            .workspace
            .layout
            .leaves()
            .into_iter()
            .find_map(|pane| {
                pane.tabs.iter().find_map(|tab| {
                    matches!(
                        tab.kind,
                        TabKind::Session { task_id: Some(id), .. } if id == task_id
                    )
                    .then_some((pane.id, tab.id))
                })
            })
    }

    /// Draws the frames a display would: bringing a tab forward focuses its
    /// content in a next-frame callback.
    fn draw_frames(cx: &mut gpui::VisualTestContext) {
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| window.simulate_next_frame(cx));
        }
        cx.run_until_parked();
    }

    /// The session being renamed, and whether its title field holds the
    /// keyboard with the given text selected for replacement.
    fn title_edit_state(
        shell: &Entity<ChroShell>,
        task_id: TaskId,
        cx: &mut gpui::VisualTestContext,
    ) -> (Option<TaskId>, bool, String) {
        cx.update(|window, cx| {
            let shell = shell.read(cx);
            let input = shell.session_state.title_edit_inputs.get(&task_id);
            (
                shell.session_state.title_editing,
                input.is_some_and(|input| input.read(cx).focus_handle().is_focused(window)),
                input
                    .map(|input| input.read(cx).content().to_owned())
                    .unwrap_or_default(),
            )
        })
    }

    /// Tabs are saved with the window while sessions live on the server. When
    /// the session list arrives, a tab whose session is neither in it nor
    /// archived on the server closes, however the session went: deleted from
    /// a phone, from `chro`, or while the app was closed.
    #[gpui::test]
    fn tabs_of_sessions_the_server_no_longer_has_close(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        let project_id = open_fixture_project(&shell, cx);
        let [live, archived, deleted, unanswered] = publish_sessions(
            &shell,
            project_id,
            &[
                "Live session",
                "Archived session",
                "Deleted session",
                "Unanswered session",
            ],
            cx,
        )[..] else {
            unreachable!()
        };
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                for (id, title) in [
                    (live, "Live session"),
                    (archived, "Archived session"),
                    (deleted, "Deleted session"),
                    (unanswered, "Unanswered session"),
                ] {
                    shell.open_session(id, title.into(), cx);
                }
            })
        });
        draw_frames(cx);

        // The session list as the next snapshot brings it: only the live one.
        cx.update(|_, cx| {
            shell.update(cx, |shell, _| {
                let only_live = shell
                    .session_state
                    .backend_tasks
                    .iter()
                    .filter(|task| task.id == live)
                    .cloned()
                    .collect();
                shell.api.begin_task_stream_epoch();
                shell.api.publish_tasks(only_live);
            })
        });
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(50));
        draw_frames(cx);

        let asked = cx.update(|_, cx| shell.read(cx).api.drain_session_checks());
        let asked_set: HashSet<_> = asked.iter().copied().collect();
        assert_eq!(asked_set, HashSet::from([archived, deleted, unanswered]));
        cx.update(|_, cx| {
            let api = shell.read(cx).api.clone();
            api.publish_session_check(crate::services::SessionCheck {
                asked: vec![archived, deleted],
                archived: Ok(HashSet::from([archived])),
            });
            api.publish_session_check(crate::services::SessionCheck {
                asked: vec![unanswered],
                archived: Err("server unreachable".into()),
            });
        });
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(50));
        draw_frames(cx);

        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(
                session_tab(shell, deleted).is_none(),
                "a deleted session's tab closes"
            );
            assert!(
                session_tab(shell, archived).is_some(),
                "an archived session stays viewable"
            );
            assert!(
                session_tab(shell, unanswered).is_some(),
                "no answer closes nothing"
            );
            assert!(session_tab(shell, live).is_some());
        });
        let again = cx.update(|_, cx| shell.read(cx).api.drain_session_checks());
        assert!(
            again.is_empty(),
            "answered sessions are not asked about again"
        );
    }

    #[gpui::test]
    fn renaming_from_the_session_menu_opens_the_session_and_edits_its_title(
        cx: &mut gpui::TestAppContext,
    ) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        let project_id = open_fixture_project(&shell, cx);
        let [task_id] = publish_sessions(&shell, project_id, &["Fix the build"], cx)[..] else {
            unreachable!()
        };

        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_session_menu(
                    task_id,
                    SessionMenuAnchor::Pointer(Point::default()),
                    window,
                    cx,
                );
                shell.apply_session_menu_command(
                    SessionMenuCommand::Run(SessionMenuItem::Rename),
                    cx,
                );
            })
        });
        draw_frames(cx);

        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(shell.session_menu.is_none(), "the menu closed");
            let (_, tab_id) = session_tab(shell, task_id).expect("the session opened in a tab");
            assert_eq!(shell.active_surface_tab().map(|tab| tab.id), Some(tab_id));
        });
        // Opening the session hands the keyboard back after the next frame;
        // the title field must still hold it then.
        assert_eq!(
            title_edit_state(&shell, task_id, cx),
            (Some(task_id), true, "Fix the build".to_owned())
        );
    }

    #[gpui::test]
    fn renaming_a_background_session_tab_activates_it_and_keeps_the_title_field_focused(
        cx: &mut gpui::TestAppContext,
    ) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        let project_id = open_fixture_project(&shell, cx);
        let [first, second] = publish_sessions(&shell, project_id, &["First", "Second"], cx)[..]
        else {
            unreachable!()
        };
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_session(first, "First".into(), cx);
                shell.open_session(second, "Second".into(), cx);
            })
        });
        cx.run_until_parked();

        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                let (pane_id, tab_id) = session_tab(shell, first).expect("the first tab");
                assert_ne!(shell.active_surface_tab().map(|tab| tab.id), Some(tab_id));
                shell.open_tab_context_menu(tab_id, pane_id, false, Point::default(), window, cx);
                let menu = shell.tab_context_menu.expect("the tab menu opened");
                assert!(
                    menu.actions().contains(&TabMenuAction::Rename),
                    "a session tab offers Rename"
                );
                shell.apply_tab_menu_action(TabMenuAction::Rename, cx);
            })
        });
        draw_frames(cx);

        cx.update(|_, cx| {
            let shell = shell.read(cx);
            let (_, tab_id) = session_tab(shell, first).expect("the first tab");
            assert_eq!(shell.active_surface_tab().map(|tab| tab.id), Some(tab_id));
        });
        assert_eq!(
            title_edit_state(&shell, first, cx),
            (Some(first), true, "First".to_owned())
        );
    }

    #[gpui::test]
    fn tabs_without_a_session_offer_no_rename(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                let pane_id = shell.workspace.layout.focused_pane_id;
                let tab_id = shell.active_surface_tab().expect("the Home tab").id;
                shell.open_tab_context_menu(tab_id, pane_id, false, Point::default(), window, cx);
                let menu = shell.tab_context_menu.expect("the tab menu opened");
                assert!(!menu.actions().contains(&TabMenuAction::Rename));
            })
        });
    }
}

#[cfg(test)]
mod project_membership_tests {
    use std::{rc::Rc, time::Duration};

    use super::*;
    use crate::shell::host::ManualClock;
    use crate::shell::optimistic_new_task_row;
    use crate::shell::test_host::{open_fixture_project, open_window};
    use crate::shell::{SidebarProjectMenu, SidebarProjectMenuAction};

    fn elsewhere() -> backend_protocol::Project {
        serde_json::from_value(serde_json::json!({
            "id": "00000000-0000-0000-0000-0000000000e1",
            "slug": "elsewhere",
            "name": "Elsewhere",
            "git_repo_path": "/elsewhere",
            "setup_script": null,
            "dev_script": null,
            "cleanup_script": null,
            "copy_files": null,
            "created_at": "2026-12-01T00:00:00Z",
            "updated_at": "2026-12-01T00:00:00Z",
            "is_general": false,
        }))
        .expect("a project")
    }

    /// Publishes the session list as the task feed would and lets it apply.
    fn publish(
        shell: &Entity<ChroShell>,
        tasks: Vec<backend_protocol::Task>,
        cx: &mut gpui::VisualTestContext,
    ) {
        cx.update(|_, cx| shell.read(cx).api.publish_tasks(tasks));
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
    }

    fn listed(shell: &Entity<ChroShell>, cx: &mut gpui::VisualTestContext) -> bool {
        cx.update(|_, cx| {
            shell
                .read(cx)
                .sidebar_project_groups()
                .iter()
                .any(|group| group.id == elsewhere().id)
        })
    }

    /// A session started outside this window (the CLI, a delegation, an
    /// automation, the phone) in a repository it never opened shows up with
    /// its project; removing the project hides it until another session
    /// starts there.
    #[gpui::test]
    fn a_project_joins_the_sidebar_when_a_session_starts_in_it(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(ManualClock::new());
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);
        let project = elsewhere();
        cx.update(|_, cx| shell.read(cx).api.publish_project_record(project.clone()));
        let session = |index: u128, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                optimistic_new_task_row(
                    TabId(Uuid::from_u128(950 + index)),
                    project.id,
                    format!("Started elsewhere {index}"),
                    shell.read(cx).utc_now(),
                )
            })
        };

        let first = session(0, cx);
        publish(&shell, vec![first.clone()], cx);
        assert!(
            listed(&shell, cx),
            "a session started elsewhere brings its project"
        );

        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.sidebar_project_menu = Some(SidebarProjectMenu {
                    project_id: project.id,
                    position: gpui::point(gpui::px(0.), gpui::px(0.)),
                    active_index: 0,
                });
                shell.apply_sidebar_project_menu_action(SidebarProjectMenuAction::Remove, cx);
            })
        });
        clock.advance(Duration::from_secs(1));
        publish(&shell, vec![first.clone()], cx);
        assert!(
            !listed(&shell, cx),
            "a removed project stays out for its old sessions"
        );

        let second = session(1, cx);
        publish(&shell, vec![first, second], cx);
        assert!(
            listed(&shell, cx),
            "a session started after the removal brings it back"
        );
    }
}
