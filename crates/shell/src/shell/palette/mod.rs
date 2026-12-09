//! Command palette state and command dispatch.

mod preview;

pub(super) use preview::*;

use super::*;

impl ChroShell {
    pub(super) fn palette_sections(&self) -> Vec<PaletteSection> {
        let mut commands = vec![PaletteCommand {
            id: "new-chat".into(),
            label: self.text(T::NewChat).into(),
        }];
        for (id, label) in [
            ("next-tab", T::TabsNext),
            ("previous-tab", T::TabsPrevious),
            ("last-tab", T::TabsLast),
        ] {
            commands.push(PaletteCommand {
                id: id.into(),
                label: self.text(label).into(),
            });
        }
        for position in 1..=8 {
            commands.push(PaletteCommand {
                id: format!("tab-position-{position}"),
                label: format!("{} {position}", self.text(T::TabsPosition)),
            });
        }
        let projects = self
            .session_state
            .backend_projects
            .iter()
            .filter(|project| !project.is_general && !project.git_repo_path.is_empty())
            .map(|project| PaletteProject {
                id: project.id.to_string(),
                name: project.name.clone(),
            })
            .collect::<Vec<_>>();
        let mut palette_tasks = self
            .session_state
            .display_tasks()
            .tasks
            .iter()
            .filter(|task| !matches!(task.status, TaskStatus::Cancelled))
            .cloned()
            .collect::<Vec<_>>();
        palette_tasks.sort_by_key(|row| std::cmp::Reverse(row.updated_at));
        let sessions = palette_tasks
            .into_iter()
            .map(|task| {
                let task_id = task.id.to_string();
                let marker = crate::session_read_state::marker(
                    &task,
                    crate::session_read_state::last_viewed_at(&self.draft_ui_state, &task_id),
                    self.automations.store.is_quiet(task.id),
                );
                let project_name = self
                    .session_state
                    .backend_projects
                    .iter()
                    .find(|project| project.id == task.project_id)
                    .and_then(|project| (!project.is_general).then(|| project.name.clone()));
                PaletteSession {
                    id: task_id,
                    title: crate::workspace_shell::palette_session_title(
                        &task.title,
                        self.text(T::SessionUnresolved),
                    ),
                    project_name,
                    needs_input: task.awaiting_input,
                    failed: marker == TaskStatusMarker::FailedUnread,
                    completed: marker == TaskStatusMarker::CompletedUnread,
                    cleaned: marker == TaskStatusMarker::Cleaned,
                    running: task.active_session_id.is_some(),
                    updated_at: task.updated_at.to_rfc3339(),
                }
            })
            .collect::<Vec<_>>();
        build_palette_sections(
            &self.workspace.command_palette.query,
            &commands,
            &projects,
            &sessions,
        )
    }

    pub(super) fn palette_items(&self) -> Vec<PaletteItem> {
        self.palette_sections()
            .into_iter()
            .flat_map(|section| section.items)
            .collect()
    }

    pub(super) fn should_render_command_palette(&self) -> bool {
        self.workspace.command_palette.open
    }

    pub(super) fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.command_palette.open {
            self.palette_input.read(cx).focus_handle().focus(window, cx);
            return;
        }
        self.dismiss_sidebar_preview();
        self.tab_context_menu = None;
        self.sidebar_project_menu = None;
        self.session_menu = None;
        self.sidebar_customize = None;
        self.project_switcher_open = false;
        self.workspace.command_palette.open();
        self.palette_input
            .update(cx, |input, cx| input.set_content("", cx));
        self.palette_input.read(cx).focus_handle().focus(window, cx);
        self.schedule_palette_preview(cx);
        cx.notify();
    }

    pub(super) fn close_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.command_palette.close();
        self.palette_preview_generation = self.palette_preview_generation.wrapping_add(1);
        self.restore_focus(window, cx);
        cx.notify();
    }

    pub(super) fn dismiss_command_palette_for_overlay(&mut self, _cx: &mut Context<Self>) {
        if !self.workspace.command_palette.open {
            return;
        }
        self.workspace.command_palette.close();
        self.palette_preview_generation = self.palette_preview_generation.wrapping_add(1);
    }

    pub(super) fn activate_palette_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.palette_items();
        let Some(item) = items
            .get(self.workspace.command_palette.active_index)
            .cloned()
        else {
            return;
        };
        self.workspace.command_palette.close();
        self.palette_preview_generation = self.palette_preview_generation.wrapping_add(1);
        match item {
            PaletteItem::Command(command) if command.id == "new-chat" => self.open_general_chat(cx),
            PaletteItem::Command(command) if command.id == "open-browser" => {
                self.open_browser_tab(cx)
            }
            PaletteItem::Command(command) if command.id == "open-cdp-browser" => {
                self.open_cdp_browser_tab(cx)
            }
            PaletteItem::Command(command) if command.id == "open-terminal" => {
                self.open_terminal_tab(window, cx)
            }
            PaletteItem::Session(session) => {
                if let Ok(task_id) = session.id.parse() {
                    self.open_session(task_id, session.title, cx);
                }
            }
            PaletteItem::Project(project) => {
                if let Ok(project_id) = project.id.parse() {
                    self.open_project(project_id, cx);
                }
            }
            PaletteItem::Command(command) => {
                if let Some(selection) = crate::tab_shortcuts::palette_selection(&command.id) {
                    self.select_tab_in_focused_pane(selection, cx);
                }
            }
        }
        self.restore_focus(window, cx);
        cx.notify();
    }

    pub(super) fn hover_palette_index(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.workspace.command_palette.active_index != index {
            self.workspace.command_palette.active_index = index;
            self.schedule_palette_preview(cx);
            cx.notify();
        }
    }

    fn active_palette_preview_key(&self) -> Option<TaskPreviewKey> {
        let item = self
            .palette_items()
            .get(self.workspace.command_palette.active_index)
            .cloned()?;
        let PaletteItem::Session(session) = item else {
            return None;
        };
        Some(TaskPreviewKey {
            task_id: session.id.parse().ok()?,
            updated_at: session.updated_at,
            awaiting_input: session.needs_input,
        })
    }

    pub(super) fn schedule_palette_preview(&mut self, cx: &mut Context<Self>) {
        self.palette_preview_generation = self.palette_preview_generation.wrapping_add(1);
        let generation = self.palette_preview_generation;
        if !self.workspace.command_palette.open {
            return;
        }
        let Some(key) = self.active_palette_preview_key() else {
            return;
        };
        if self
            .session_state
            .task_previews
            .get(&key.task_id)
            .is_some_and(|preview| {
                preview.updated_at == key.updated_at && preview.awaiting_input == key.awaiting_input
            })
        {
            return;
        }
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            let _ = shell.update(cx, |shell, _cx| {
                if shell.workspace.command_palette.open
                    && shell.palette_preview_generation == generation
                    && shell.active_palette_preview_key().as_ref() == Some(&key)
                {
                    shell.api.request_task_preview(key);
                }
            });
        })
        .detach();
    }
}
