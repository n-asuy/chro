use super::super::*;

impl Focusable for ChroShell {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ChroShell {
    /// Root-scene dialogs suppress native panes while mounted. Deferred
    /// popups use the native overlay plane and leave their pane visible.
    pub(in crate::shell) fn modal_surface_covers_panes(&self) -> bool {
        self.inbox_panel.open
            || self.surfaces.is_mounted("inbox")
            || self.modal_surface_except_inbox()
    }

    pub(in crate::shell) fn modal_surface_except_inbox(&self) -> bool {
        self.session_icon_picker.is_some()
            || self.settings_state.settings_modal_open
            || self.should_render_command_palette()
            || self.release_notes_open
            || self.project_switcher_open
            || self.conversation_views.expanded_mermaid.is_some()
            || self.conversation_views.expanded_svg.is_some()
            || self.pending_destructive_action.is_some()
            || self.polish_state.removal.is_some()
            || self.automations.dialog.is_some()
            || self.automations.deleting.is_some()
            || self.remote_hosts.dialog.is_some()
            || self.remote_hosts.removing.is_some()
            || self.issues.picker_open()
            || self.issues.dialog_open()
            || self.resident.stop_confirm
            || self.resident.quit_confirm.is_some()
            || [
                "settings",
                "palette",
                "release-notes",
                "project-switcher",
                "destructive",
                "session-removal",
                "file-delete",
                "file-move",
                "onboarding",
                "automation-dialog",
                "automation-delete",
                "remote-host-dialog",
                "remote-host-remove",
                "issue-picker",
                "account-dialog",
                "backend-stop",
                "backend-quit",
            ]
            .iter()
            .any(|key| self.surfaces.is_mounted(key))
    }
}

impl Render for ChroShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let render_started = self.metrics.now();
        if self.is_edge() {
            self.document_selection.borrow_mut().begin_frame();
            let _document_scope = DocumentScope::enter(self.document_selection.clone());
            return self.region(
                regions::Region::Edge,
                gpui::StyleRefinement::default().size_full(),
                cx,
            );
        }
        let render_activity = match &self.resize_drag {
            Some(ResizeDrag::Dock {
                side: DockSide::Left,
                ..
            }) => "resize-left",
            Some(ResizeDrag::Dock {
                side: DockSide::Right,
                ..
            }) => "resize-right",
            Some(ResizeDrag::Split { .. }) => "resize-split",
            Some(ResizeDrag::CbaseColumn { .. }) => "resize-column",
            None => self.performance_activity.unwrap_or("other"),
        };
        self.root_work
            .sync_window_inputs(window.viewport_size(), window.scale_factor());
        let prepare = self.root_work.take_prepare();
        if let Some(failure) = self.render_failure.clone() {
            self.publish_accessibility_if_needed(window, cx, render_activity);
            let view = self.render_failure_view(failure, cx);
            return super::window_frame::frame(view.into_any_element(), window);
        }
        if prepare {
            let route = match self.workspace.layout.active_tab().map(|tab| &tab.kind) {
                Some(TabKind::Settings) => "settings",
                Some(TabKind::Session { .. }) => "session",
                Some(TabKind::File { .. }) => "file",
                Some(TabKind::Gallery { .. }) => "gallery",
                Some(TabKind::Skills) => "skills",
                Some(TabKind::Automations) => "automations",
                Some(TabKind::Terminal { .. }) => "terminal",
                _ => "workspace",
            };
            if self.last_recorded_route != Some(route) {
                self.last_recorded_route = Some(route);
                self.host
                    .developer_event("ui.route", serde_json::json!({ "route": route }));
                self.metrics.begin_input("route");
            }
            let project_name = self
                .workspace
                .active_project()
                .and_then(|active| active.server_project_id)
                .and_then(|id| {
                    self.sessions
                        .read(cx)
                        .backend_projects()
                        .iter()
                        .find(|project| project.id == id)
                })
                .map(|project| project.name.as_str());
            let resource = self
                .workspace
                .layout
                .active_tab()
                .and_then(|tab| match &tab.kind {
                    TabKind::Session {
                        task_id: Some(id), ..
                    } => self
                        .sessions
                        .read(cx)
                        .display_task(*id)
                        .map(|task| task.title),
                    TabKind::File { .. } => Some(tab.title.clone()),
                    _ => None,
                });
            window.set_window_title(&crate::workspace_shell::window_title(
                project_name,
                resource.as_deref(),
            ));
            let locale = self.locale();
            if self.reported_locale != Some(locale) {
                // Host chrome (the application menu) follows the UI's locale.
                self.reported_locale = Some(locale);
                self.lifecycle(
                    ui_core::host::Lifecycle::SetLocale {
                        language: locale.language_tag().into(),
                    },
                    cx,
                );
            }
            self.ensure_search_focus_notifications(window, cx);
            self.ensure_archived_limit_blur(window, cx);
            self.ensure_empty_pane_composers(cx);
            self.sync_inbox(cx);
            self.sync_directory_requests(cx);
        }
        self.document_selection.borrow_mut().begin_frame();
        let _document_scope = DocumentScope::enter(self.document_selection.clone());
        self.surfaces.begin_frame();
        if prepare {
            self.save_file_left_behind(cx);
        }
        let dirty_surfaces = self.workspace.layout.leaves().len()
            + usize::from(!self.workspace.chrome.left_dock.collapsed)
            + usize::from(!self.workspace.chrome.right_dock.collapsed);
        let rendered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            #[cfg(debug_assertions)]
            if std::mem::take(&mut self.e2e_render_panic_pending) {
                panic!("injected render-boundary panic");
            }
            let dark = self.effective_dark(window);
            self.current_dark = dark;
            p::apply_appearance(dark, cx);
            p::sync_focus_ring(cx);
            if prepare {
                self.advance_pending_file_tree_reveal(cx);
                self.ensure_created_entry_rename(window, cx);
                self.ensure_active_file_tree_path(cx);
                self.ensure_file_title_focus_out_subscriptions(window, cx);
                let pending_find_requests = self
                    .pending_codemirror_find_requests
                    .drain()
                    .collect::<Vec<_>>();
                for resource in pending_find_requests {
                    self.open_file_editor_find(resource, window, cx);
                }
                self.ensure_browser_sessions(cx);
                self.ensure_terminal_sessions(cx);
                self.ensure_open_galleries();
                self.sync_followed_feeds();
                self.ensure_approval_focus_notifications(window, cx);
                self.ensure_launch_inputs(window, cx);
                self.record_navigation_location();
                self.metrics.finish_work(
                    self.metrics.is_enabled().then_some(render_started),
                    "shell-prepare",
                    render_activity,
                );
                let work_started = self.metrics.work_started();
                let snapshot = self.api_snapshot(cx);
                self.metrics
                    .finish_work(work_started, "api-snapshot", render_activity);
                let work_started = self.metrics.work_started();
                self.api.publish(snapshot);
                self.metrics
                    .finish_work(work_started, "api-publish", render_activity);
            }
            self.publish_accessibility_if_needed(window, cx, render_activity);
            let elements_started = self.metrics.work_started();
            let visible_native_files =
                self.workspace
                    .layout
                    .leaves()
                    .into_iter()
                    .filter(|leaf| {
                        !self.pane_maximized || leaf.id == self.workspace.layout.focused_pane_id
                    })
                    .filter_map(|leaf| {
                        let TabKind::File { path, task_run_id } = &leaf.active_tab()?.kind else {
                            return None;
                        };
                        (is_pdf_path(path)
                            || is_video_path(path)
                            || is_audio_path(path)
                            || (is_html_path(path)
                                && self.file_resource(path, *task_run_id).is_some_and(
                                    |resource| self.file_editor_preview.contains(&resource),
                                )))
                        .then(|| self.file_resource(path, *task_run_id))
                        .flatten()
                    })
                    .collect::<HashSet<_>>();
            let covered_by_modal = crate::workspace_shell::native_panes_covered(
                self.modal_surface_covers_panes(),
                cx.has_active_drag(),
            );
            for (resource, native_view) in self.file_native_views.borrow().iter() {
                let native_view = &native_view;
                native_view.set_suppressed(covered_by_modal);
                if !visible_native_files.contains(resource) {
                    native_view.hide();
                }
            }
            let visible_excalidraw_files = self
                .workspace
                .layout
                .leaves()
                .into_iter()
                .filter(|leaf| {
                    !self.pane_maximized || leaf.id == self.workspace.layout.focused_pane_id
                })
                .filter_map(|leaf| {
                    let TabKind::File { path, task_run_id } = &leaf.active_tab()?.kind else {
                        return None;
                    };
                    (editor_view::detect_document_kind(path, false)
                        == editor_view::DocumentKind::Excalidraw)
                        .then(|| self.file_resource(path, *task_run_id))
                        .flatten()
                })
                .collect::<HashSet<_>>();
            for (resource, session) in &self.file_excalidraw_sessions {
                let native_view = &session.native_view;
                native_view.set_suppressed(covered_by_modal);
                if !visible_excalidraw_files.contains(resource) {
                    native_view.hide();
                }
            }
            let visible_codemirror_files = self
                .workspace
                .layout
                .leaves()
                .into_iter()
                .filter(|leaf| {
                    !self.pane_maximized || leaf.id == self.workspace.layout.focused_pane_id
                })
                .filter_map(|leaf| {
                    let TabKind::File { path, task_run_id } = &leaf.active_tab()?.kind else {
                        return None;
                    };
                    let resource = self.file_resource(path, *task_run_id)?;
                    let kind = editor_view::detect_document_kind(path, false);
                    let special_properties_view = is_markdown_path(path)
                        && self.file_views.frontmatter_editors.contains_key(&resource)
                        && !self.file_views.frontmatter_source.contains(&resource);
                    (!special_properties_view
                        && !self.file_changes_shown(&resource)
                        && !self.file_editor_preview.contains(&resource)
                        && !matches!(kind, editor_view::DocumentKind::Excalidraw))
                    .then_some(resource)
                })
                .collect::<HashSet<_>>();
            let visible_file_tabs = self
                .workspace
                .layout
                .leaves()
                .into_iter()
                .filter(|leaf| {
                    !self.pane_maximized || leaf.id == self.workspace.layout.focused_pane_id
                })
                .filter_map(|leaf| {
                    let TabKind::File { path, task_run_id } = &leaf.active_tab()?.kind else {
                        return None;
                    };
                    self.file_resource(path, *task_run_id)
                })
                .collect::<HashSet<_>>();
            let visible_frontmatter_codemirror_files = self
                .workspace
                .layout
                .leaves()
                .into_iter()
                .filter(|leaf| {
                    !self.pane_maximized || leaf.id == self.workspace.layout.focused_pane_id
                })
                .filter_map(|leaf| {
                    let TabKind::File { path, task_run_id } = &leaf.active_tab()?.kind else {
                        return None;
                    };
                    let resource = self.file_resource(path, *task_run_id)?;
                    (is_markdown_path(path)
                        && self.file_views.frontmatter_editors.contains_key(&resource)
                        && !self.file_views.frontmatter_source.contains(&resource)
                        && !self.file_changes_shown(&resource)
                        && !self.file_editor_preview.contains(&resource))
                    .then_some(resource)
                })
                .collect::<HashSet<_>>();
            for (resource, session) in &self.file_codemirror_sessions {
                let native_view = &session.native_view;
                native_view.set_suppressed(covered_by_modal);
                if !visible_codemirror_files.contains(resource) {
                    native_view.hide();
                }
                let frontmatter_view = &session.frontmatter_native_view;
                frontmatter_view.set_suppressed(covered_by_modal);
                if !visible_frontmatter_codemirror_files.contains(resource) {
                    frontmatter_view.hide();
                }
                if let Some(changes) = &session.changes {
                    let changes_view = &changes.native_view;
                    changes_view.set_suppressed(covered_by_modal);
                    if !visible_file_tabs.contains(resource) {
                        changes_view.hide();
                    }
                }
            }
            let visible_browser_tabs = self
                .workspace
                .layout
                .leaves()
                .into_iter()
                .filter(|leaf| {
                    !self.pane_maximized || leaf.id == self.workspace.layout.focused_pane_id
                })
                .filter_map(|leaf| {
                    matches!(
                        leaf.active_tab().map(|tab| &tab.kind),
                        Some(TabKind::Browser { .. })
                    )
                    .then_some(leaf.active_tab_id)
                    .flatten()
                })
                .collect::<HashSet<_>>();
            for (tab_id, session) in &self.browser_sessions {
                let native_view = &session.native_view;
                native_view.set_suppressed(covered_by_modal);
                if !visible_browser_tabs.contains(tab_id) {
                    native_view.hide();
                }
            }

            if !covered_by_modal {
                if let Some(tab_id) = self.pending_tab_focus.take() {
                    let shell = cx.entity().downgrade();
                    window.on_next_frame(move |window, cx| {
                        let _ = shell.update(cx, |shell, cx| {
                            if shell
                                .active_surface_tab()
                                .is_some_and(|tab| tab.id == tab_id)
                                && !shell.modal_surface_covers_panes()
                            {
                                shell.focus_active_tab_content(window, cx);
                            }
                        });
                    });
                }
            }

            let root = div()
                .key_context("ChroWorkspace")
                .track_focus(&self.focus)
                .capture_key_down(cx.listener(|shell, event: &KeyDownEvent, window, cx| {
                    shell.end_route_landing();
                    let modifiers = event.keystroke.modifiers;
                    if crate::developer_events::recordable_key(&event.keystroke.key, modifiers.platform || modifiers.control || modifiers.alt) {
                        shell.host.developer_event("ui.key", serde_json::json!({"key":event.keystroke.key,"meta":modifiers.platform,"ctrl":modifiers.control,"alt":modifiers.alt,"shift":modifiers.shift}));
                    }
                    if shell.handle_inbox_key(event, window, cx) { return; }
                    if shell.handle_dictation_key(event, window, cx) { return; }
                    // Reserve tab chords before focused inputs/terminals consume them.
                    if shell.handle_tab_shortcut(event, window, cx) { return; }
                    if shell.handle_pane_maximize_shortcut(event, window, cx) { return; }
                    // A settings control can retain focus when onboarding is reopened.
                    // Its key binding must not consume the modal's primary shortcut.
                    if shell.settings_state.onboarding.open {
                        shell.on_key_down(event, window, cx);
                    }
                }))
                .on_key_down(cx.listener(Self::on_key_down))
                .on_action(cx.listener(Self::on_system_select_all))
                .on_action(cx.listener(Self::on_system_copy))
                .on_action(cx.listener(Self::on_system_cut))
                .capture_any_mouse_down(cx.listener(
                    |shell, event: &MouseDownEvent, _window, cx| {
                        shell.end_route_landing();
                        shell.host.developer_event("ui.click", serde_json::json!({"button":format!("{:?}",event.button),"x":f32::from(event.position.x),"y":f32::from(event.position.y)}));
                        if event.button == MouseButton::Left
                            && shell.document_selection.borrow_mut().clear()
                        {
                            cx.notify();
                        }
                    },
                ))
                .on_action(cx.listener(Self::on_system_paste))
                .on_action(cx.listener(Self::on_menu_toggle_pane_maximize))
                .on_action(cx.listener(Self::on_menu_next_tab))
                .on_action(cx.listener(Self::on_menu_previous_tab))
                .on_action(cx.listener(Self::on_menu_close_active_tab))
                .on_action(cx.listener(Self::on_menu_close_window))
                .on_action(cx.listener(Self::on_menu_toggle_fullscreen))
                .on_action(cx.listener(Self::on_menu_minimize_window))
                .on_action(cx.listener(Self::on_menu_zoom_window))
                .on_action(cx.listener(Self::on_menu_zoom_in))
                .on_action(cx.listener(Self::on_menu_zoom_out))
                .on_action(cx.listener(Self::on_menu_reset_zoom))
                .on_action(cx.listener(Self::on_open_project_window))
                .on_drop(cx.listener(|shell, paths: &ExternalPaths, window, cx| {
                    let Some(tab_id) = shell.global_file_drop_target(window, cx) else {
                        return;
                    };
                    shell.queue_image_paths(tab_id, paths.paths().to_vec(), cx);
                }))
                .on_mouse_move(cx.listener(|shell, event: &MouseMoveEvent, _window, cx| {
                    shell.update_pointer(event, cx)
                }))
                .on_scroll(cx.listener(|shell, _event: &ScrollEvent, window, cx| {
                    // The menu is anchored to text that scrolling moves away.
                    shell.close_conversation_context_menu(cx);
                    if shell.sidebar_preview_visible.is_some()
                        || shell.overview_project_switcher_open
                    {
                        shell.metrics.begin_input("scroll");
                        shell.dismiss_sidebar_preview();
                        shell.dismiss_overview_project_switcher(window, cx);
                        cx.notify();
                    }
                }))
                .on_mouse_down(
                    MouseButton::Navigate(gpui::NavigationDirection::Back),
                    cx.listener(|shell, _event: &MouseDownEvent, _window, cx| {
                        shell.navigate_back(cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Navigate(gpui::NavigationDirection::Forward),
                    cx.listener(|shell, _event: &MouseDownEvent, _window, cx| {
                        shell.navigate_forward(cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|shell, _event: &MouseDownEvent, window, cx| {
                        shell.accessibility_focus_control = None;
                        // A visible tooltip is dismissed by its own trigger's
                        // press handler in `TooltipExt::tooltip_text`, which is
                        // the only element a press can reach while it is up.
                        if shell.references_popover.take().is_some()
                            || shell.overview_project_switcher_open
                        {
                            shell.metrics.begin_input("pointer");
                            shell.dismiss_overview_project_switcher(window, cx);
                            cx.notify();
                        }
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|shell, _event: &MouseUpEvent, _window, cx| {
                        shell.finish_resize(cx);
                        shell.finish_text_selection(cx);
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|shell, _event: &MouseUpEvent, _window, cx| {
                        shell.finish_resize(cx);
                        shell.finish_text_selection(cx);
                    }),
                )
                .relative()
                .flex()
                .flex_col()
                .size_full()
                .bg(p::workspace_bg())
                .text_color(p::text())
                .font(p::ui_font())
                .child(self.metrics.measure_work("top-bar", render_activity, || self.region(regions::Region::TopBar, gpui::StyleRefinement::default().w_full().h(px(TOP_BAR_HEIGHT)).flex_none(), cx)))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .gap(px(PANE_GAP))
                        .px(px(PANE_GAP))
                        .pb(px(PANE_GAP))
                        .child(self.metrics.measure_work("left-dock", render_activity, || self.animated_left_dock(cx)))
                        .child(self.metrics.measure_work("center", render_activity, || self.region(regions::Region::Center, gpui::StyleRefinement::default().flex_1().min_w_0().h_full(), cx)))
                        .when(
                            self.workspace.chrome.right_dock.active_panel.is_some(),
                            |row| row.child(self.metrics.measure_work("right-dock", render_activity, || self.animated_right_dock(window, cx))),
                        ),
                )
                // Painted after the bar and the panes so its pills sit on top
                // of the title bar's drag region.
                .children(self.title_bar_tabs(cx))
                .children(self.surfaces.render("inbox",self.inbox_panel.open.then_some(()),POPUP_DURATION,|()|self.render_inbox_panel(window,cx)))
                .when_some(self.session_icon_picker, |root, id| root.child(div().id("session-icon-picker-outside").absolute().inset_0().on_mouse_down(MouseButton::Left,cx.listener(|s,_,_,cx|{s.session_icon_picker=None;cx.notify();}))).child(self.session_icon_picker_popover(id, window, cx)))
                .children(self.surfaces.render(
                    "palette",
                    self.should_render_command_palette().then(|| {
                        (
                            self.palette_sections(cx),
                            self.workspace.command_palette.active_index,
                        )
                    }),
                    DIALOG_DURATION,
                    |(sections, active_index)| {
                        self.command_palette(sections, active_index, window, cx)
                    },
                ))
                .children(self.surfaces.render_overlay(
                    "tab_context_menu",
                    self.tab_context_menu,
                    POPUP_DURATION,
                    |menu| self.tab_context_menu(menu, window, cx),
                ))
                .children(self.surfaces.render_overlay(
                    "sidebar_project_menu",
                    self.sidebar_project_menu,
                    POPUP_DURATION,
                    |menu| self.sidebar_project_context_menu(menu, window, cx),
                ))
                .children(self.surfaces.render_overlay(
                    "session_menu",
                    self.session_menu,
                    POPUP_DURATION,
                    |menu| self.session_menu_overlay(menu, window, cx),
                ))
                .children(self.surfaces.render_overlay(
                    "file_tree_context_menu",
                    self.file_tree_context_menu.clone(),
                    POPUP_DURATION,
                    |menu| self.file_tree_context_menu(menu, window, cx),
                ))
                .children(self.surfaces.render_overlay(
                    "conversation_context_menu",
                    self.conversation_views.context_menu,
                    POPUP_DURATION,
                    |menu| self.conversation_context_menu(menu, window, cx),
                ))
                .children(self.surfaces.render_overlay(
                    "cli-status",
                    self.cli_status_menu_open.then_some(()),
                    POPUP_DURATION,
                    |()| self.cli_status_menu(cx),
                ))
                .children(self.surfaces.render_overlay(
                    "feedback",
                    self.feedback_popover_open.then_some(()),
                    POPUP_DURATION,
                    |()| self.feedback_popover(window, cx),
                ))
                .children(self.surfaces.render_overlay(
                    "title-bar-more",
                    self.title_bar_more_open.then_some(()),
                    POPUP_DURATION,
                    |()| self.title_bar_more_menu(window, cx),
                ))
                .children(self.surfaces.render(
                    "release-notes",
                    self.release_notes_open.then_some(()),
                    DIALOG_DURATION,
                    |()| self.release_notes_modal(cx),
                ))
                .children(self.surfaces.render(
                    "settings",
                    self.settings_state.settings_modal_open.then_some(()),
                    DIALOG_DURATION,
                    |()| self.settings_modal(cx),
                ))
                .children(self.surfaces.render(
                    "issue-picker",
                    self.issues.picker_open().then_some(()),
                    DIALOG_DURATION,
                    |()| self.issue_picker(window, cx),
                ))
                .children(self.surfaces.render(
                    "account-dialog",
                    self.issues.dialog_open().then_some(()),
                    DIALOG_DURATION,
                    |()| self.account_dialog(cx),
                ))
                .children(self.surfaces.render_overlay(
                    "sidebar-customize",
                    self.sidebar_customize.map(|_| ()),
                    POPUP_DURATION,
                    |()| self.sidebar_customize_menu(window, cx),
                ))
                .children(self.surfaces.render(
                    "project-switcher",
                    self.project_switcher_open.then_some(()),
                    POPUP_DURATION,
                    |()| self.project_switcher(window, cx),
                ))
                .children(self.surfaces.render_overlay(
                    "archive",
                    self.archive_list.as_ref().map(|list| list.project_id()),
                    POPUP_DURATION,
                    |project_id| self.archive_popover(project_id, window, cx),
                ))
                .when_some(self.sidebar_preview_visible, |root, task_id| {
                    root.child(self.sidebar_session_preview(task_id, window, cx))
                })
                .children(self.svg_overlay(cx))
                .when_some(
                    self.conversation_views.expanded_mermaid.clone(),
                    |root, expanded| root.child(self.mermaid_expanded_overlay(expanded, cx)),
                )
                .children(self.surfaces.render(
                    "destructive",
                    self.pending_destructive_action.clone(),
                    DIALOG_DURATION,
                    |pending| self.destructive_confirmation(pending, cx),
                ))
                .children(self.surfaces.render(
                    "session-removal",
                    self.polish_state.removal.clone(),
                    DIALOG_DURATION,
                    |pending| self.session_removal_dialog(pending, cx),
                ))
                .children(self.surfaces.render_overlay(
                    "automation-row-menu",
                    self.automations.row_menu,
                    POPUP_DURATION,
                    |(id, position)| self.automation_row_menu(id, position, window, cx),
                ))
                .children(self.surfaces.render(
                    "automation-dialog",
                    self.automations.dialog.is_some().then_some(()),
                    DIALOG_DURATION,
                    |()| self.automation_dialog(window, cx),
                ))
                .children(self.surfaces.render(
                    "automation-delete",
                    self.automations.deleting.clone(),
                    DIALOG_DURATION,
                    |automation| self.automation_delete_confirmation(automation, cx),
                ))
                .children(self.surfaces.render(
                    "remote-host-dialog",
                    self.remote_hosts.dialog.is_some().then_some(()),
                    DIALOG_DURATION,
                    |()| self.remote_host_dialog(cx),
                ))
                .children(self.surfaces.render(
                    "remote-host-remove",
                    self.remote_hosts.removing.clone(),
                    DIALOG_DURATION,
                    |host| self.remote_host_remove_confirmation(host, cx),
                ))
                .children(self.surfaces.render(
                    "backend-stop",
                    self.resident.stop_confirm.then_some(()),
                    DIALOG_DURATION,
                    |()| self.resident_stop_dialog(cx),
                ))
                .children(self.surfaces.render(
                    "backend-quit",
                    self.resident.quit_confirm.is_some().then_some(()),
                    DIALOG_DURATION,
                    |()| self.resident_quit_dialog(cx),
                ))
                .children(self.surfaces.render(
                    "file-delete",
                    self.pending_file_delete.clone(),
                    DIALOG_DURATION,
                    |pending| self.file_delete_confirmation(pending, cx),
                ))
                .children(self.surfaces.render(
                    "file-move",
                    self.pending_file_move.clone(),
                    DIALOG_DURATION,
                    |pending| self.file_move_dialog(pending, cx),
                ))
                .child(self.region(
                    regions::Region::Tooltip,
                    gpui::StyleRefinement::default().absolute().inset_0(),
                    cx,
                ))
                .children(self.screen_share_banner(cx))
                .children(self.surfaces.render_overlay(
                    "toast",
                    self.toast.clone(),
                    POPUP_DURATION,
                    |toast| self.toast_overlay(toast, cx),
                ))
                .children(
                    self.surfaces.render(
                        "onboarding",
                        self.settings_state
                            .onboarding
                            .open
                            .then(|| self.settings_state.onboarding.clone()),
                        DIALOG_DURATION,
                        |state| {
                            let welcome = state.step == crate::onboarding::OnboardingStep::Welcome;
                            div()
                                .absolute()
                                .inset_0()
                                .children(self.surfaces.render(
                                    "onboarding-welcome",
                                    welcome.then(|| state.clone()),
                                    DIALOG_DURATION,
                                    |state| self.onboarding_overlay(state, cx),
                                ))
                                .children(self.surfaces.render(
                                    "onboarding-setup",
                                    (!welcome).then_some(state),
                                    DIALOG_DURATION,
                                    |state| self.onboarding_overlay(state, cx),
                                ))
                                .into_any_element()
                        },
                    ),
                )
                .when_some(
                    self.resize_drag.as_ref().map(ResizeDrag::cursor),
                    |root, cursor| {
                        // Pointer capture for a resize drag, as the reference's
                        // setPointerCapture: the resize cursor holds however fast
                        // the pointer leaves the handle, and nothing underneath
                        // hovers or opens a preview until the drag ends.
                        root.child(
                            div()
                                .id("resize-drag-capture")
                                .absolute()
                                .inset_0()
                                .occlude()
                                .cursor(cursor)
                                .on_mouse_move(cx.listener(
                                    |shell, event: &MouseMoveEvent, _, cx| {
                                        shell.update_pointer(event, cx)
                                    },
                                ))
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(|shell, _: &MouseUpEvent, _, cx| {
                                        shell.finish_resize(cx)
                                    }),
                                ),
                        )
                    },
                )
                .when(!self.focus.is_focused(window), |root| root)
                .when_some(self.previous_panic_report.clone(), |root, report| {
                    root.child(self.previous_panic_overlay(report, cx))
                })
                .into_any_element();
            let root = self.surfaces.root(root);
            self.metrics
                .finish_work(elements_started, "shell-elements", render_activity);
            root
        }));
        self.metrics
            .finish_render(render_started, dirty_surfaces, render_activity);
        if self.metrics.is_enabled() {
            let present_metrics = self.metrics.clone();
            let sidebar_ready = rendered.is_ok() && self.startup_metadata_applied;
            let session_ready = sidebar_ready
                && self.active_surface_tab().is_some_and(|tab| {
                    let TabKind::Session {
                        task_id: Some(task),
                        ..
                    } = &tab.kind
                    else {
                        return false;
                    };
                    let model = self.conversation_model.read(cx);
                    !model.entries(*task).is_empty()
                        || matches!(model.stream(*task), Some(ConversationStreamState::Ready))
                });
            let overview_composer_ready = self.active_surface_tab().is_some_and(|tab| {
                matches!(tab.kind, TabKind::Overview) && self.composers.contains_key(&tab.id)
            });
            let workspace_ready = crate::shell::performance::workspace_content_ready(
                sidebar_ready,
                self.workspace.active_project().is_some(),
                overview_composer_ready,
                session_ready,
            );
            window.on_next_frame(move |_window, _app| {
                present_metrics.finish_present(render_started, render_activity);
                // These are callbacks after constructing real content, not
                // timestamps from the GPU or display scanout.
                if sidebar_ready {
                    present_metrics.mark("first_sidebar_content_callback_ms");
                }
                if session_ready {
                    present_metrics.mark("first_session_content_callback_ms");
                }
                if workspace_ready {
                    present_metrics.mark("first_workspace_content_callback_ms");
                }
            });
        }
        match rendered {
            Ok(element) => {
                let element = self
                    .metrics
                    .measure_root(element.into_any_element(), render_activity);
                super::window_frame::frame(element.into_any_element(), window)
            }
            Err(payload) => {
                super::window_frame::frame(self.render_panic(payload, window, cx), window)
            }
        }
    }
}

impl ChroShell {
    pub(in crate::shell) fn render_panic(
        &mut self,
        payload: Box<dyn std::any::Any + Send>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.render_error_count = self.render_error_count.saturating_add(1);
        let details = format!(
            "{}\n\n{}",
            crate::diagnostic_text::panic_message(payload.as_ref()),
            std::backtrace::Backtrace::force_capture()
        );
        self.lifecycle(ui_core::host::Lifecycle::PanicHandled, cx);
        // Never attach the panic payload or backtrace: either can contain
        // user content and absolute paths.
        self.host.developer_event(
            "error_boundary",
            serde_json::json!({
                "label": "shell.render",
                "message": "render boundary panic",
            }),
        );
        let failure = RenderFailure { details };
        self.render_failure = Some(failure.clone());
        let accessibility = self.accessibility_snapshot(window, cx);
        self.submit_accessibility(accessibility);
        let view = self.render_failure_view(failure, cx);
        view.into_any_element()
    }
}
