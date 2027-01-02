//! Accessibility tree projection and native action routing.

mod approvals;
mod dictation;
pub(crate) mod painted;

use super::*;

impl ChroShell {
    pub(super) fn publish_accessibility_if_needed(
        &mut self,
        _window: &Window,
        cx: &mut Context<Self>,
        activity: &'static str,
    ) {
        let handle = self.window_handle;
        let shell = cx.entity().downgrade();
        // Read completed region geometry/scroll state after prepaint. This
        // publishes in this foreground turn without requesting another frame.
        cx.defer(move |cx| {
            let _profile = crate::metrics::idle::scope("accessibility");
            let _ = handle.update(cx, |_, window, app| {
                let _ = shell.update(app, |shell, cx| {
                    shell.publish_accessibility_now(window, cx, activity)
                });
            });
        });
    }
    fn publish_accessibility_now(&mut self, window: &Window, cx: &App, activity: &'static str) {
        let geometry = self.accessibility_geometry_key(cx);
        if !self.root_work.accessibility_due(
            window.focused(cx),
            window.viewport_size(),
            window.scale_factor(),
            geometry,
        ) {
            return;
        }
        let work_started = self.metrics.work_started();
        let snapshot = self.accessibility_snapshot(window, cx);
        self.metrics
            .finish_work(work_started, "accessibility-tree", activity);
        let work_started = self.metrics.work_started();
        self.submit_accessibility(snapshot);
        self.metrics
            .finish_work(work_started, "accessibility-submit", activity);
    }

    /// Keeps `snapshot` for routing assistive actions and hands its tree to
    /// the host.
    pub(super) fn submit_accessibility(
        &mut self,
        snapshot: crate::accessibility::AccessibilitySnapshot,
    ) {
        if snapshot == *self.accessibility {
            return;
        }
        if let Err(error) = self.host.accessibility_update(snapshot.update().clone()) {
            tracing::warn!(%error, "accessibility tree not published");
        }
        self.accessibility = std::sync::Arc::new(snapshot);
        self.api.publish_accessibility(self.accessibility.clone());
    }
    /// Where a region view was last laid out.
    fn laid_out_region(
        &self,
        region: regions::Region,
        cx: &App,
    ) -> Option<crate::accessibility::LogicalRect> {
        let bounds = self
            .region_views
            .borrow()
            .get(&region)?
            .read(cx)
            .bounds
            .get()?;
        Some(crate::accessibility::LogicalRect::new(
            f64::from(f32::from(bounds.origin.x)),
            f64::from(f32::from(bounds.origin.y)),
            f64::from(f32::from(bounds.size.width)),
            f64::from(f32::from(bounds.size.height)),
        ))
    }

    fn accessibility_geometry_key(&self, cx: &App) -> u64 {
        use std::hash::Hasher;
        let mut key = std::collections::hash_map::DefaultHasher::new();
        self.painted_accessibility.revision().hash(&mut key);
        let mut list = |state: &ListState| hash_accessibility_list_geometry(state, &mut key);
        list(&self.sidebar_list_state);
        self.conversation_views.for_each_list_state(&mut list);
        for state in self.file_tree_list_states.borrow().values() {
            list(state);
        }
        for state in self.file_document_list_states.borrow().values() {
            list(state);
        }
        for state in self.diff_list_states.borrow().values() {
            list(state);
        }
        for state in self.gallery_list_states.borrow().values() {
            list(state);
        }
        for (region, view) in self.region_views.borrow().iter() {
            region.hash(&mut key);
            if let Some(bounds) = view.read(cx).bounds.get() {
                hash_accessibility_bounds(bounds, &mut key);
            }
        }
        key.finish()
    }
    fn append_composer_controls_accessibility(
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

        if self.append_voice_controls_accessibility(tree, parent, key, tab_id, composer_origin, cx)
        {
            return;
        }
        let (pane_x, composer_y) = composer_origin;
        tree.add(
            parent,
            format!("{key}.composer.tools"),
            Role::Button,
            self.text(T::AddContextButtonAria),
            None,
            LogicalRect::new(pane_x + 12.0, composer_y + 38.0, 32.0, 32.0),
            NodeState {
                disabled: self.tab_is_stopping(tab_id, cx),
                expanded: Some(self.composer_tools_menu == Some(tab_id)),
                ..NodeState::default()
            },
            &[Action::Click, Action::Focus],
            Some(format!("composer.tools:{tab_id}")),
        );

        let (model, secondary) = self.runtime_pill_labels(tab_id, cx);
        let runtime_value = secondary
            .map(|secondary| format!("{model} · {secondary}"))
            .unwrap_or(model);
        tree.add(
            parent,
            format!("{key}.composer.runtime"),
            Role::ComboBox,
            self.text(T::ModelAxisLabel),
            Some(runtime_value),
            LogicalRect::new(pane_x + 52.0, composer_y + 38.0, 180.0, 32.0),
            NodeState {
                disabled: !self.runtime_picker_enabled(tab_id, cx),
                expanded: Some(self.runtime_menu.is_some_and(|menu| menu.tab_id == tab_id)),
                ..NodeState::default()
            },
            &[Action::Click, Action::Focus],
            Some(format!("composer.runtime:{tab_id}")),
        );
        self.append_conflict_tray_accessibility(tree, parent, key, tab_id, composer_origin, cx);

        let Some(tray_kind) = self.execution_tray(tab_id, cx) else {
            return;
        };
        let Some(execution) = self.execution_options.get(&tab_id) else {
            return;
        };
        if tray_kind == ExecutionTrayKind::Initialize {
            tree.add_button(
                parent,
                format!("{key}.composer.initialize-git"),
                self.text(T::ComposerInitializeGit),
                LogicalRect::new(pane_x + 12.0, composer_y - 30.0, 200.0, 24.0),
                format!("composer-git-init:{tab_id}"),
                NodeState {
                    disabled: execution.loading,
                    busy: execution.loading,
                    ..NodeState::default()
                },
            );
            return;
        }

        let menu = self.execution_menu.filter(|menu| menu.tab_id == tab_id);
        let branches = tray_kind == ExecutionTrayKind::Branches;
        if branches && !self.new_session_location_options(tab_id, cx).is_empty() {
            let location = self
                .cloud_submission_location(tab_id, cx)
                .unwrap_or_default();
            tree.add(
                parent,
                format!("{key}.composer.location"),
                Role::ComboBox,
                self.text(T::CloudWorkIn),
                Some(
                    crate::remote_hosts::location_label(location, &self.remote_hosts.registry)
                        .text(self.locale()),
                ),
                LogicalRect::new(pane_x + 8.0, composer_y - 42.0, 140.0, 30.0),
                NodeState {
                    expanded: Some(
                        menu.is_some_and(|menu| menu.view == ExecutionMenuView::Location),
                    ),
                    ..NodeState::default()
                },
                &[Action::Click, Action::Focus],
                Some(format!("composer.execution-location:{tab_id}")),
            );
        }
        let git_chips = branches
            && crate::remote_hosts::shows_git_chips(
                self.cloud_submission_location(tab_id, cx)
                    .unwrap_or_default(),
            );
        if git_chips {
            tree.add(
                parent,
                format!("{key}.composer.branch"),
                Role::ComboBox,
                self.text(T::EnvironmentFromLabel),
                Some(
                    execution
                        .base_branch
                        .clone()
                        .unwrap_or_else(|| "main".to_owned()),
                ),
                LogicalRect::new(pane_x + 12.0, composer_y - 42.0, 144.0, 30.0),
                NodeState {
                    expanded: Some(menu.is_some_and(|menu| menu.view == ExecutionMenuView::Branch)),
                    ..NodeState::default()
                },
                &[Action::Click, Action::Focus],
                Some(format!("composer.execution-branch:{tab_id}")),
            );
            tree.add(
                parent,
                format!("{key}.composer.mode"),
                Role::ComboBox,
                self.text(T::SettingsTabsWorkspace),
                Some(
                    if execution.use_worktree {
                        self.text(T::EnvironmentWorktreeLabel)
                    } else {
                        self.text(T::EnvironmentLocalLabel)
                    }
                    .to_owned(),
                ),
                LogicalRect::new(pane_x + 160.0, composer_y - 42.0, 128.0, 30.0),
                NodeState {
                    expanded: Some(menu.is_some_and(|menu| menu.view == ExecutionMenuView::Mode)),
                    ..NodeState::default()
                },
                &[Action::Click, Action::Focus],
                Some(format!("composer.execution-mode:{tab_id}")),
            );
        }
        if let Some(menu) = menu {
            let picker_y = (composer_y - 42.0 - 150.0).max(12.0);
            let picker_x = pane_x
                + match menu.view {
                    ExecutionMenuView::Project
                    | ExecutionMenuView::Branch
                    | ExecutionMenuView::Location => 8.0,
                    ExecutionMenuView::Mode => 150.0,
                };
            let picker = tree.add_container(
                parent,
                format!("composer.execution-picker:{tab_id}"),
                Role::Menu,
                self.text(match menu.view {
                    ExecutionMenuView::Project => T::Projects,
                    ExecutionMenuView::Branch => T::EnvironmentFromLabel,
                    ExecutionMenuView::Mode => T::ExecutionEnvironmentSearch,
                    ExecutionMenuView::Location => T::CloudWorkIn,
                }),
                LogicalRect::new(picker_x, picker_y, 256.0, 150.0),
            );
            tree.add_text_input(
                picker,
                format!("{key}.execution-search"),
                self.text(match menu.view {
                    ExecutionMenuView::Project => T::Projects,
                    ExecutionMenuView::Branch => T::BranchSelectorSearchPlaceholder,
                    ExecutionMenuView::Mode => T::ExecutionEnvironmentSearch,
                    ExecutionMenuView::Location => T::CloudWorkIn,
                }),
                execution.branch_query.clone(),
                false,
                LogicalRect::new(picker_x + 8.0, picker_y + 4.0, 240.0, 32.0),
                "execution.search",
                false,
            );
            let choices = match menu.view {
                ExecutionMenuView::Project => self
                    .filtered_project_choices(tab_id, cx)
                    .into_iter()
                    .filter_map(|project_id| {
                        let project = self
                            .sessions
                            .read(cx)
                            .backend_projects()
                            .iter()
                            .find(|project| project.id == project_id)?;
                        let (_, label) =
                            super::conversation::project_choice_label(project, self.locale());
                        Some((label, execution.project_id == Some(project_id)))
                    })
                    .collect::<Vec<_>>(),
                ExecutionMenuView::Branch => self
                    .filtered_execution_branches(tab_id)
                    .into_iter()
                    .map(|branch| {
                        let checked =
                            execution.base_branch.as_deref() == Some(branch.name.as_str());
                        (branch.name, checked)
                    })
                    .collect::<Vec<_>>(),
                ExecutionMenuView::Mode => self
                    .filtered_execution_modes(tab_id)
                    .into_iter()
                    .map(|(mode, label)| (label.to_string(), mode == execution.use_worktree))
                    .collect(),
                ExecutionMenuView::Location => {
                    let current = self
                        .cloud_submission_location(tab_id, cx)
                        .unwrap_or_default();
                    self.filtered_location_options(tab_id, cx)
                        .into_iter()
                        .map(|option| {
                            (option.label.text(self.locale()), option.location == current)
                        })
                        .collect()
                }
            };
            if choices.is_empty() {
                tree.add(
                    picker,
                    format!("{key}.execution-empty"),
                    Role::Label,
                    self.text(T::ExecutionPickerEmpty),
                    None,
                    LogicalRect::new(picker_x + 8.0, picker_y + 42.0, 240.0, 32.0),
                    NodeState::default(),
                    &[],
                    None,
                );
            }
            for (index, (label, checked)) in choices.into_iter().enumerate() {
                tree.add(
                    picker,
                    format!("{key}.execution-choice-{index}"),
                    Role::MenuItem,
                    label,
                    None,
                    LogicalRect::new(
                        picker_x + 4.0,
                        picker_y + 42.0 + index as f64 * 31.0,
                        248.0,
                        31.0,
                    ),
                    NodeState {
                        selected: checked,
                        ..NodeState::default()
                    },
                    &[Action::Click, Action::Focus],
                    Some(format!("execution.choice:{index}")),
                );
            }
        }
    }

    fn append_settings_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        key: &str,
        bounds: crate::accessibility::LogicalRect,
        cx: &gpui::App,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        use accesskit::{Action, Role};

        let locale = self.locale();
        let section_label = self.settings_state.settings_section.label(locale);
        let content = tree.add_container(
            parent,
            format!("{key}.active"),
            Role::Group,
            section_label,
            bounds,
        );
        let x = bounds.x + 12.0;
        let width = (bounds.width - 24.0).max(1.0);

        match self.settings_state.settings_section {
            crate::settings_view::SettingsSection::General => {
                let preferences = self.settings.read(cx).preferences().current();
                let disabled = matches!(
                    self.settings.read(cx).preferences(),
                    PreferencesState::Loading(_)
                ) || preferences.is_none();
                let selected_language = if preferences
                    .is_some_and(|value| value.language == backend_protocol::LanguagePreference::Ja)
                {
                    "日本語"
                } else {
                    "English"
                };
                let language = tree.add_container(
                    content,
                    format!("{key}.language"),
                    Role::Group,
                    self.text(T::LanguageCardTitle),
                    LogicalRect::new(x, bounds.y + 12.0, width, 64.0),
                );
                tree.add(
                    language,
                    format!("{key}.language.selector"),
                    Role::ComboBox,
                    self.text(T::LanguageFieldLabel),
                    Some(selected_language.to_owned()),
                    LogicalRect::new(x + width - 160.0, bounds.y + 26.0, 160.0, 36.0),
                    NodeState {
                        disabled,
                        expanded: Some(
                            self.settings_state.settings_menu_open
                                == Some(crate::settings_view::SettingsMenu::Language),
                        ),
                        ..NodeState::default()
                    },
                    &[Action::Click, Action::Focus],
                    Some("settings.language-menu".to_owned()),
                );
                if self.settings_state.settings_menu_open
                    == Some(crate::settings_view::SettingsMenu::Language)
                {
                    let menu = tree.add_container(
                        language,
                        format!("{key}.language.menu"),
                        Role::Menu,
                        self.text(T::LanguageFieldLabel),
                        LogicalRect::new(x + width - 192.0, bounds.y + 68.0, 192.0, 72.0),
                    );
                    for (index, (suffix, label, control, selected)) in [
                        (
                            "en",
                            "English",
                            "settings.language:en",
                            selected_language == "English",
                        ),
                        (
                            "ja",
                            "日本語",
                            "settings.language:ja",
                            selected_language == "日本語",
                        ),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        tree.add(
                            menu,
                            format!("{key}.language.option.{suffix}"),
                            Role::MenuItem,
                            label,
                            None,
                            LogicalRect::new(
                                x + width - 188.0,
                                bounds.y + 72.0 + index as f64 * 30.0,
                                184.0,
                                28.0,
                            ),
                            NodeState {
                                selected,
                                ..NodeState::default()
                            },
                            &[Action::Click, Action::Focus],
                            Some(control.to_owned()),
                        );
                    }
                }
                tree.add(
                    content,
                    format!("{key}.version"),
                    Role::Label,
                    self.text(T::AppVersionCardTitle),
                    Some(format!("v{}", crate::product::version())),
                    LogicalRect::new(x, bounds.y + 88.0, width, 30.0),
                    NodeState::default(),
                    &[],
                    None,
                );
                self.append_background_settings_accessibility(
                    tree,
                    content,
                    key,
                    LogicalRect::new(x, bounds.y + 160.0, width, 256.0),
                );
                self.append_beta_settings_accessibility(
                    tree,
                    content,
                    key,
                    LogicalRect::new(x, bounds.y + 440.0, width, 160.0),
                );
                self.append_voice_settings_accessibility(
                    tree,
                    content,
                    key,
                    LogicalRect::new(x, bounds.y + 620.0, width, 36.0),
                );
            }
            crate::settings_view::SettingsSection::Appearance => {
                let theme_loading = matches!(
                    self.settings.read(cx).appearance(),
                    AppearanceConfigState::Loading(_)
                );
                let theme_menu_open = self.settings_state.settings_menu_open
                    == Some(crate::settings_view::SettingsMenu::Theme);
                tree.add(
                    content,
                    format!("{key}.theme"),
                    Role::ComboBox,
                    self.text(T::AppearanceThemeTitle),
                    Some(
                        match self.settings_state.app_settings.appearance.theme {
                            ui_core::ThemeMode::System => self.text(T::AppearanceThemeSystem),
                            ui_core::ThemeMode::Light => self.text(T::AppearanceThemeLight),
                            ui_core::ThemeMode::Dark => self.text(T::AppearanceThemeDark),
                        }
                        .to_owned(),
                    ),
                    LogicalRect::new(x, bounds.y + 64.0, width, 52.0),
                    NodeState {
                        disabled: theme_loading,
                        expanded: Some(theme_menu_open),
                        ..NodeState::default()
                    },
                    &[Action::Click, Action::Focus],
                    Some("settings.theme-menu".to_owned()),
                );
                if theme_menu_open {
                    let menu = tree.add_container(
                        content,
                        format!("{key}.theme.menu"),
                        Role::Menu,
                        self.text(T::AppearanceThemeTitle),
                        LogicalRect::new(x + width - 220.0, bounds.y + 116.0, 220.0, 112.0),
                    );
                    for (index, (suffix, label, control, mode)) in [
                        (
                            "system",
                            self.text(T::AppearanceThemeSystem),
                            "settings.theme:system",
                            ui_core::ThemeMode::System,
                        ),
                        (
                            "light",
                            self.text(T::AppearanceThemeLight),
                            "settings.theme:light",
                            ui_core::ThemeMode::Light,
                        ),
                        (
                            "dark",
                            self.text(T::AppearanceThemeDark),
                            "settings.theme:dark",
                            ui_core::ThemeMode::Dark,
                        ),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        tree.add(
                            menu,
                            format!("{key}.theme.option.{suffix}"),
                            Role::MenuItem,
                            label,
                            None,
                            LogicalRect::new(
                                x + width - 216.0,
                                bounds.y + 120.0 + index as f64 * 30.0,
                                212.0,
                                28.0,
                            ),
                            NodeState {
                                selected: self.settings_state.app_settings.appearance.theme == mode,
                                ..NodeState::default()
                            },
                            &[Action::Click, Action::Focus],
                            Some(control.to_owned()),
                        );
                    }
                }
            }
            crate::settings_view::SettingsSection::Workspace => {
                let preferences = self.settings.read(cx).preferences().current();
                let disabled = matches!(
                    self.settings.read(cx).preferences(),
                    PreferencesState::Loading(_)
                ) || preferences.is_none();
                tree.add_toggle(
                    content,
                    format!("{key}.hidden-entries"),
                    self.text(T::HiddenFilesCardTitle),
                    LogicalRect::new(x, bounds.y + 12.0, width, 48.0),
                    "settings.preference:hidden-entries",
                    preferences.is_some_and(|value| value.show_hidden_entries),
                    disabled,
                );
                tree.add_toggle(
                    content,
                    format!("{key}.nest-delegations"),
                    self.text(T::NestDelegationsCardTitle),
                    LogicalRect::new(x, bounds.y + 68.0, width, 48.0),
                    "settings.preference:nest-delegations",
                    crate::session_preferences::nest_delegations(&self.draft_ui_state),
                    false,
                );
                self.append_merge_settings_accessibility(
                    tree,
                    content,
                    key,
                    LogicalRect::new(x, bounds.y + 184.0, width, 168.0),
                    cx,
                );
            }
            crate::settings_view::SettingsSection::Editor => {
                let config = self
                    .settings
                    .read(cx)
                    .editor()
                    .current()
                    .cloned()
                    .unwrap_or_default();
                let disabled = matches!(
                    self.settings.read(cx).editor(),
                    EditorConfigState::Loading(None)
                );
                let font_menu_open = self.settings_state.settings_menu_open
                    == Some(crate::settings_view::SettingsMenu::EditorFontSize);
                let line_height_menu_open = self.settings_state.settings_menu_open
                    == Some(crate::settings_view::SettingsMenu::EditorLineHeight);
                tree.add(
                    content,
                    format!("{key}.font-size"),
                    Role::ComboBox,
                    self.text(T::EditorFontSizeTitle),
                    Some(format!("{}px", config.font_size)),
                    LogicalRect::new(x, bounds.y + 64.0, width, 52.0),
                    NodeState {
                        disabled,
                        expanded: Some(font_menu_open),
                        ..NodeState::default()
                    },
                    &[Action::Click, Action::Focus],
                    Some("settings.editor.font-size:menu".to_owned()),
                );
                tree.add(
                    content,
                    format!("{key}.line-height"),
                    Role::ComboBox,
                    self.text(T::EditorLineHeightTitle),
                    Some(format!("{:.1}", config.line_height)),
                    LogicalRect::new(x, bounds.y + 120.0, width, 52.0),
                    NodeState {
                        disabled,
                        expanded: Some(line_height_menu_open),
                        ..NodeState::default()
                    },
                    &[Action::Click, Action::Focus],
                    Some("settings.editor.line-height:menu".to_owned()),
                );
                if font_menu_open {
                    let menu = tree.add_container(
                        content,
                        format!("{key}.font-size.menu"),
                        Role::Menu,
                        self.text(T::EditorFontSizeTitle),
                        LogicalRect::new(x + width - 120.0, bounds.y + 116.0, 120.0, 364.0),
                    );
                    for (index, size) in EDITOR_FONT_SIZES.iter().copied().enumerate() {
                        tree.add(
                            menu,
                            format!("{key}.font-size.option.{size}"),
                            Role::MenuItem,
                            format!("{size}px"),
                            None,
                            LogicalRect::new(
                                x + width - 116.0,
                                bounds.y + 120.0 + index as f64 * 30.0,
                                112.0,
                                28.0,
                            ),
                            NodeState {
                                selected: config.font_size == size,
                                ..NodeState::default()
                            },
                            &[Action::Click, Action::Focus],
                            Some(format!("settings.editor.font-size:{size}")),
                        );
                    }
                }
                if line_height_menu_open {
                    let menu = tree.add_container(
                        content,
                        format!("{key}.line-height.menu"),
                        Role::Menu,
                        self.text(T::EditorLineHeightTitle),
                        LogicalRect::new(x + width - 120.0, bounds.y + 172.0, 120.0, 304.0),
                    );
                    for (index, line_height) in EDITOR_LINE_HEIGHTS.iter().copied().enumerate() {
                        tree.add(
                            menu,
                            format!("{key}.line-height.option.{line_height:.1}"),
                            Role::MenuItem,
                            format!("{line_height:.1}"),
                            None,
                            LogicalRect::new(
                                x + width - 116.0,
                                bounds.y + 176.0 + index as f64 * 30.0,
                                112.0,
                                28.0,
                            ),
                            NodeState {
                                selected: (config.line_height - line_height).abs() < f32::EPSILON,
                                ..NodeState::default()
                            },
                            &[Action::Click, Action::Focus],
                            Some(format!("settings.editor.line-height:{line_height:.1}")),
                        );
                    }
                }
            }
            crate::settings_view::SettingsSection::Notifications => {
                let config = self
                    .settings
                    .read(cx)
                    .notifications()
                    .current()
                    .cloned()
                    .unwrap_or_default();
                let loading = matches!(
                    self.settings.read(cx).notifications(),
                    NotificationConfigState::Loading(_)
                );
                tree.add_toggle(
                    content,
                    format!("{key}.notifications.enabled"),
                    self.text(T::NotificationsEnabledTitle),
                    LogicalRect::new(x, bounds.y + 12.0, width, 48.0),
                    "settings.notification:enabled",
                    config.enabled,
                    loading,
                );
                tree.add_toggle(
                    content,
                    format!("{key}.notifications.task-complete"),
                    self.text(T::NotificationsOnTaskCompleteTitle),
                    LogicalRect::new(x, bounds.y + 68.0, width, 48.0),
                    "settings.notification:task-complete",
                    config.enabled && config.on_task_complete,
                    loading || !config.enabled,
                );
                tree.add_toggle(
                    content,
                    format!("{key}.notifications.input-needed"),
                    self.text(T::NotificationsOnInputNeededTitle),
                    LogicalRect::new(x, bounds.y + 124.0, width, 48.0),
                    "settings.notification:input-needed",
                    config.enabled && config.on_input_needed,
                    loading || !config.enabled,
                );
            }
            crate::settings_view::SettingsSection::Developer => {
                self.append_developer_settings_accessibility(
                    tree,
                    content,
                    key,
                    LogicalRect::new(x, bounds.y + 64.0, width, bounds.height - 64.0),
                    cx,
                );
                self.append_local_runtime_accessibility(
                    tree,
                    content,
                    key,
                    LogicalRect::new(x, bounds.y + 340.0, width, 340.0),
                    cx,
                );
            }
            crate::settings_view::SettingsSection::Mobile => {
                self.append_mobile_settings_accessibility(tree, content, key, bounds, cx);
            }
            crate::settings_view::SettingsSection::Mcp => {
                self.append_mcp_settings_accessibility(tree, content, key, bounds, cx);
            }
            crate::settings_view::SettingsSection::Agents => {
                self.append_agents_settings_accessibility(tree, content, key, bounds, cx);
            }
            crate::settings_view::SettingsSection::Plugins => {
                self.append_plugins_accessibility(tree, content, key, bounds)
            }
            crate::settings_view::SettingsSection::Connections => {}
            crate::settings_view::SettingsSection::CloudLocations => {
                let hosts = if self.remote_hosts_enabled() {
                    self.append_remote_hosts_accessibility(tree, content, key, bounds);
                    self.remote_hosts.registry.hosts().len()
                } else {
                    0
                };
                self.append_run_location_accessibility(
                    tree,
                    content,
                    key,
                    LogicalRect::new(x, bounds.y + 120.0 + hosts as f64 * 58.0, width, 240.0),
                );
            }
        }
    }

    fn append_merge_settings_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        key: &str,
        bounds: crate::accessibility::LogicalRect,
        cx: &gpui::App,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        use accesskit::{Live, Role};

        let loading = matches!(
            self.settings_state.merge_settings_panel.load,
            MergeSettingsLoadState::NotLoaded | MergeSettingsLoadState::Loading
        );
        let saving = matches!(
            self.settings_state.merge_settings_panel.save,
            MergeSettingsSaveState::Saving
        );
        let group = tree.add_container(
            parent,
            format!("{key}.merge"),
            Role::Group,
            "Merge Commit Template",
            bounds,
        );
        tree.add(
            group,
            format!("{key}.merge.help"),
            Role::Label,
            self.text(T::MergeCommitTemplateTitle),
            Some(self.text(T::MergeCommitTemplateDescription).into()),
            LogicalRect::new(bounds.x, bounds.y, bounds.width - 110.0, 52.0),
            NodeState::default(),
            &[],
            None,
        );
        tree.add_button(
            group,
            format!("{key}.merge.reset"),
            self.text(T::MergeCommitTemplateResetLabel),
            LogicalRect::new(bounds.x + bounds.width - 104.0, bounds.y + 8.0, 100.0, 30.0),
            "settings.merge.reset",
            NodeState {
                disabled: loading || saving,
                ..NodeState::default()
            },
        );
        tree.add_text_input(
            group,
            format!("{key}.merge.template"),
            "Merge commit template",
            self.settings_state
                .merge_commit_template_input
                .read(cx)
                .content(),
            false,
            LogicalRect::new(bounds.x, bounds.y + 58.0, bounds.width, 72.0),
            "settings.merge.template",
            loading,
        );
        let feedback = match &self.settings_state.merge_settings_panel.load {
            MergeSettingsLoadState::Failed(error) => Some((
                Live::Assertive,
                format!("Could not load merge settings: {error}"),
            )),
            _ => match &self.settings_state.merge_settings_panel.save {
                MergeSettingsSaveState::Saved => {
                    Some((Live::Polite, self.text(T::SavedButton).into()))
                }
                MergeSettingsSaveState::Failed(error) => Some((
                    Live::Assertive,
                    format!("Could not save merge settings: {error}"),
                )),
                MergeSettingsSaveState::Idle | MergeSettingsSaveState::Saving => None,
            },
        };
        if let Some((live, message)) = feedback {
            tree.add(
                group,
                format!("{key}.merge.feedback"),
                Role::Status,
                message,
                None,
                LogicalRect::new(bounds.x, bounds.y + 136.0, bounds.width, 28.0),
                NodeState {
                    live: Some(live),
                    ..NodeState::default()
                },
                &[],
                None,
            );
        }
    }

    fn append_mcp_settings_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        key: &str,
        bounds: crate::accessibility::LogicalRect,
        cx: &gpui::App,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        use accesskit::{Action, Live, Role};

        let x = bounds.x + 12.0;
        let y = bounds.y + 12.0;
        let width = (bounds.width - 24.0).max(1.0);
        let loading = matches!(
            self.settings_state.mcp_panel.load,
            McpConfigLoadState::Loading
        );
        let saving = matches!(self.settings_state.mcp_panel.save, McpSaveState::Saving);
        let target_menu_open = self.settings_state.settings_menu_open
            == Some(crate::settings_view::SettingsMenu::McpTarget);
        tree.add(
            parent,
            format!("{key}.mcp.targets"),
            Role::ComboBox,
            self.text(T::McpTargetAgentLabel),
            Some(
                self.executor_option_label(self.settings_state.mcp_panel.target)
                    .to_owned(),
            ),
            LogicalRect::new(x, y, width, 42.0),
            NodeState {
                expanded: Some(target_menu_open),
                disabled: loading || saving,
                ..NodeState::default()
            },
            &[Action::Click, Action::Focus],
            Some("settings.mcp.target-menu".to_owned()),
        );
        if target_menu_open {
            let menu = tree.add_container(
                parent,
                format!("{key}.mcp.targets.menu"),
                Role::Menu,
                self.text(T::McpTargetAgentLabel),
                LogicalRect::new(x + width - 220.0, y + 42.0, 220.0, 82.0),
            );
            for (index, target) in super::settings::MCP_TARGET_EXECUTORS
                .into_iter()
                .enumerate()
            {
                let suffix = target.cli_name();
                let control = format!("settings.mcp.target:{suffix}");
                tree.add(
                    menu,
                    format!("{key}.mcp.targets.option.{suffix}"),
                    Role::MenuItem,
                    self.executor_option_label(target),
                    None,
                    LogicalRect::new(
                        x + width - 216.0,
                        y + 46.0 + index as f64 * 30.0,
                        212.0,
                        28.0,
                    ),
                    NodeState {
                        selected: self.settings_state.mcp_panel.target == target,
                        ..NodeState::default()
                    },
                    &[Action::Click, Action::Focus],
                    Some(control),
                );
            }
        }

        let status_supported = self.settings_state.mcp_panel.target != BaseCodingAgent::Pi;
        let status = tree.add_container(
            parent,
            format!("{key}.mcp.connection"),
            Role::Group,
            self.text(T::McpStatusCardTitle),
            LogicalRect::new(x, y + 50.0, width, 126.0),
        );
        tree.add_button(
            status,
            format!("{key}.mcp.connection.check"),
            if matches!(
                self.settings_state.mcp_panel.connection,
                McpConnectionState::Loading
            ) {
                self.text(T::McpStatusChecking)
            } else {
                self.text(T::McpStatusCheckButton)
            },
            LogicalRect::new(x, y + 58.0, 132.0, 30.0),
            "settings.mcp.check",
            NodeState {
                disabled: !status_supported
                    || matches!(
                        self.settings_state.mcp_panel.connection,
                        McpConnectionState::Loading
                    ),
                ..NodeState::default()
            },
        );
        match &self.settings_state.mcp_panel.connection {
            McpConnectionState::Ready { result, checked_at } => {
                tree.add(
                    status,
                    format!("{key}.mcp.connection.summary"),
                    Role::Status,
                    if result.ok {
                        "MCP connection check passed"
                    } else {
                        "MCP connection check failed"
                    },
                    Some(format!("Last checked {checked_at}")),
                    LogicalRect::new(x + 140.0, y + 58.0, width - 140.0, 30.0),
                    NodeState {
                        live: Some(Live::Polite),
                        ..NodeState::default()
                    },
                    &[],
                    None,
                );
                let list = tree.add_container(
                    status,
                    format!("{key}.mcp.connection.servers"),
                    Role::List,
                    "MCP servers",
                    LogicalRect::new(x, y + 92.0, width, 72.0),
                );
                for (index, server) in result.servers.iter().enumerate() {
                    tree.add(
                        list,
                        format!("{key}.mcp.connection.server.{index}"),
                        Role::ListItem,
                        &server.name,
                        Some(format!(
                            "{}; {}; {}",
                            server.command,
                            if server.connected {
                                self.text(T::McpStatusConnected)
                            } else {
                                self.text(T::McpStatusDisconnected)
                            },
                            checked_at
                        )),
                        LogicalRect::new(x, y + 94.0 + index as f64 * 30.0, width, 28.0),
                        NodeState::default(),
                        &[],
                        None,
                    );
                }
                if result.servers.is_empty() {
                    tree.add(
                        list,
                        format!("{key}.mcp.connection.empty"),
                        Role::Status,
                        self.text(T::McpStatusNoServers),
                        None,
                        LogicalRect::new(x, y + 94.0, width, 28.0),
                        NodeState::default(),
                        &[],
                        None,
                    );
                }
            }
            McpConnectionState::Failed { error, checked_at } => {
                tree.add(
                    status,
                    format!("{key}.mcp.connection.error"),
                    Role::Alert,
                    error,
                    Some(format!("Last checked {checked_at}")),
                    LogicalRect::new(x + 140.0, y + 58.0, width - 140.0, 56.0),
                    NodeState {
                        live: Some(Live::Assertive),
                        ..NodeState::default()
                    },
                    &[],
                    None,
                );
            }
            McpConnectionState::NotChecked | McpConnectionState::Loading => {}
        }

        let config = tree.add_container(
            parent,
            format!("{key}.mcp.config"),
            Role::Group,
            self.text(T::McpJsonCardTitle),
            LogicalRect::new(x, y + 184.0, width, 430.0),
        );
        if let McpConfigLoadState::Ready(response) = &self.settings_state.mcp_panel.load {
            tree.add(
                config,
                format!("{key}.mcp.config.path"),
                Role::Label,
                "Configuration file",
                Some(format!(
                    "{}; {} server{}{}",
                    response.config_path,
                    response.servers_count,
                    if response.servers_count == 1 { "" } else { "s" },
                    if response.mcp_config.is_toml_config {
                        "; native format TOML"
                    } else {
                        ""
                    }
                )),
                LogicalRect::new(x, y + 190.0, width, 28.0),
                NodeState::default(),
                &[],
                None,
            );
        }
        tree.add_button(
            config,
            format!("{key}.mcp.config.reload"),
            self.text(T::ReloadButton),
            LogicalRect::new(x, y + 224.0, 84.0, 30.0),
            "settings.mcp.reload",
            NodeState {
                disabled: loading || saving,
                ..NodeState::default()
            },
        );
        tree.add_button(
            config,
            format!("{key}.mcp.config.save"),
            match self.settings_state.mcp_panel.save {
                McpSaveState::Saving => self.text(T::SavingButton),
                McpSaveState::Saved => self.text(T::SavedButton),
                McpSaveState::Failed(_) => self.text(T::SaveButton),
                McpSaveState::Idle => self.text(T::SaveButton),
            },
            LogicalRect::new(x + 92.0, y + 224.0, 96.0, 30.0),
            "settings.mcp.save",
            NodeState {
                disabled: loading
                    || !self.settings_state.mcp_panel.dirty
                    || self.settings_state.mcp_panel.validation_error.is_some()
                    || saving,
                ..NodeState::default()
            },
        );
        tree.add_text_input(
            config,
            format!("{key}.mcp.config.editor"),
            "MCP server configuration JSON",
            self.settings_state.mcp_editor.read(cx).content(),
            true,
            LogicalRect::new(x, y + 262.0, width, 310.0),
            "settings.mcp.editor",
            loading
                || matches!(
                    self.settings_state.mcp_panel.load,
                    McpConfigLoadState::Failed(_)
                ),
        );
        let messages = [
            match &self.settings_state.mcp_panel.load {
                McpConfigLoadState::Failed(error) => Some((
                    "load",
                    true,
                    format!("Failed to load MCP settings: {error}"),
                )),
                _ => None,
            },
            self.settings_state
                .mcp_panel
                .parse_warning
                .as_ref()
                .map(|message| ("warning", false, message.clone())),
            self.settings_state
                .mcp_panel
                .validation_error
                .as_ref()
                .map(|message| ("validation", true, message.clone())),
            match &self.settings_state.mcp_panel.save {
                McpSaveState::Failed(error) => Some((
                    "save",
                    true,
                    format!("Failed to save MCP settings: {error}"),
                )),
                _ => None,
            },
        ];
        for (index, (suffix, assertive, message)) in messages.into_iter().flatten().enumerate() {
            tree.add(
                config,
                format!("{key}.mcp.config.message.{suffix}"),
                if assertive { Role::Alert } else { Role::Status },
                message,
                None,
                LogicalRect::new(x, y + 578.0 + index as f64 * 24.0, width, 22.0),
                NodeState {
                    live: Some(if assertive {
                        Live::Assertive
                    } else {
                        Live::Polite
                    }),
                    ..NodeState::default()
                },
                &[],
                None,
            );
        }
    }

    fn append_remote_hosts_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        key: &str,
        bounds: crate::accessibility::LogicalRect,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};

        let x = bounds.x + 12.0;
        let y = bounds.y + 12.0;
        let width = (bounds.width - 24.0).max(1.0);
        tree.add_button(
            parent,
            format!("{key}.remote-hosts.add"),
            self.text(T::RemoteHostAdd),
            LogicalRect::new(x + width - 64.0, y + 40.0, 64.0, 28.0),
            "settings.remote-host:add",
            NodeState::default(),
        );
        for (index, details) in self.remote_hosts.registry.hosts().iter().enumerate() {
            let host = &details.host;
            let row_y = y + 80.0 + index as f64 * 58.0;
            let (_, status) = crate::remote_hosts::host_summary(self.locale(), details);
            tree.add_toggle(
                parent,
                format!("{key}.remote-hosts.{}", host.id),
                format!("{} ({status})", host.name),
                LogicalRect::new(x, row_y, width, 56.0),
                format!("settings.remote-host-enabled:{}", host.id),
                host.enabled,
                false,
            );
            tree.add_button(
                parent,
                format!("{key}.remote-hosts.{}.edit", host.id),
                format!("{}: {}", host.name, self.text(T::RemoteHostEdit)),
                LogicalRect::new(x + width - 80.0, row_y + 14.0, 28.0, 28.0),
                format!("settings.remote-host-edit:{}", host.id),
                NodeState::default(),
            );
        }
    }

    fn append_agents_settings_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        key: &str,
        bounds: crate::accessibility::LogicalRect,
        cx: &gpui::App,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        use accesskit::{Action, Live, Role};

        let x = bounds.x + 12.0;
        let y = bounds.y + 12.0;
        let width = (bounds.width - 24.0).max(1.0);
        self.append_launch_agents_accessibility(tree, parent, key, bounds, cx);

        let busy = matches!(
            self.settings_state.pi_credentials_panel.mutation,
            PiCredentialMutationState::Saving(_) | PiCredentialMutationState::Deleting(_)
        );
        let pi = tree.add_container(
            parent,
            format!("{key}.pi"),
            Role::Group,
            self.text(T::AgentsPiCredentialsTitle),
            LogicalRect::new(x, y + 278.0, width, 330.0),
        );
        tree.add(
            pi,
            format!("{key}.pi.security"),
            Role::Label,
            "Secret values are write-only and are never read back",
            None,
            LogicalRect::new(x, y + 284.0, width, 28.0),
            NodeState::default(),
            &[],
            None,
        );
        tree.add_button(
            pi,
            format!("{key}.pi.reload"),
            self.text(T::ReloadButton),
            LogicalRect::new(x, y + 316.0, 84.0, 30.0),
            "settings.pi.reload",
            NodeState {
                disabled: busy,
                ..NodeState::default()
            },
        );
        match &self.settings_state.pi_credentials_panel.load {
            PiCredentialsLoadState::Ready(credentials) => {
                let list = tree.add_container(
                    pi,
                    format!("{key}.pi.credentials"),
                    Role::List,
                    "Configured pi providers",
                    LogicalRect::new(x, y + 352.0, width, 94.0),
                );
                for (index, credential) in credentials.iter().enumerate() {
                    let item = tree.add(
                        list,
                        format!("{key}.pi.credential.{}", credential.provider),
                        Role::ListItem,
                        pi_provider_label(&credential.provider),
                        Some(credential.kind.clone()),
                        LogicalRect::new(x, y + 354.0 + index as f64 * 38.0, width, 36.0),
                        NodeState::default(),
                        &[],
                        None,
                    );
                    tree.add_button(
                        item,
                        format!("{key}.pi.credential.{}.delete", credential.provider),
                        format!(
                            "Remove {} credential",
                            pi_provider_label(&credential.provider)
                        ),
                        LogicalRect::new(
                            x + width - 92.0,
                            y + 358.0 + index as f64 * 38.0,
                            86.0,
                            28.0,
                        ),
                        format!("settings.pi.delete:{}", credential.provider),
                        NodeState {
                            disabled: busy,
                            ..NodeState::default()
                        },
                    );
                }
                if credentials.is_empty() {
                    tree.add(
                        list,
                        format!("{key}.pi.credentials.empty"),
                        Role::Status,
                        "No pi provider credentials configured",
                        None,
                        LogicalRect::new(x, y + 354.0, width, 30.0),
                        NodeState::default(),
                        &[],
                        None,
                    );
                }
            }
            PiCredentialsLoadState::Failed(error) => {
                tree.add(
                    pi,
                    format!("{key}.pi.load-error"),
                    Role::Alert,
                    format!("Could not load pi credentials: {error}"),
                    None,
                    LogicalRect::new(x + 92.0, y + 316.0, width - 92.0, 30.0),
                    NodeState {
                        live: Some(Live::Assertive),
                        ..NodeState::default()
                    },
                    &[],
                    None,
                );
            }
            PiCredentialsLoadState::NotLoaded | PiCredentialsLoadState::Loading => {}
        }

        let provider_label =
            if self.settings_state.pi_credentials_panel.selected_provider == "__custom__" {
                self.text(T::PiApiKeyProviderCustom)
            } else {
                pi_provider_label(&self.settings_state.pi_credentials_panel.selected_provider)
            };
        tree.add(
            pi,
            format!("{key}.pi.provider"),
            Role::ComboBox,
            "Provider",
            Some(provider_label.to_owned()),
            LogicalRect::new(x, y + 454.0, 210.0, 34.0),
            NodeState {
                disabled: busy,
                expanded: Some(self.settings_state.pi_credentials_panel.provider_menu_open),
                ..NodeState::default()
            },
            &[Action::Click, Action::Focus],
            Some("settings.pi.provider-menu".into()),
        );
        if self.settings_state.pi_credentials_panel.provider_menu_open {
            let menu = tree.add_container(
                pi,
                format!("{key}.pi.provider.menu"),
                Role::Menu,
                "Provider options",
                LogicalRect::new(x, y + 490.0, 210.0, 290.0),
            );
            for (index, (id, label)) in PI_CREDENTIAL_PROVIDERS
                .iter()
                .copied()
                .chain(std::iter::once((
                    "__custom__",
                    self.text(T::PiApiKeyProviderCustom),
                )))
                .enumerate()
            {
                tree.add(
                    menu,
                    format!("{key}.pi.provider.option.{id}"),
                    Role::MenuItem,
                    label,
                    None,
                    LogicalRect::new(x + 2.0, y + 492.0 + index as f64 * 28.0, 206.0, 26.0),
                    NodeState {
                        selected: self.settings_state.pi_credentials_panel.selected_provider == id,
                        ..NodeState::default()
                    },
                    &[Action::Click, Action::Focus],
                    Some(format!("settings.pi.provider:{id}")),
                );
            }
        }
        if self.settings_state.pi_credentials_panel.selected_provider == "__custom__" {
            tree.add_text_input(
                pi,
                format!("{key}.pi.custom-provider"),
                "Custom provider identifier",
                self.settings_state
                    .pi_custom_provider_input
                    .read(cx)
                    .content(),
                false,
                LogicalRect::new(x + 218.0, y + 454.0, 160.0, 34.0),
                "settings.pi.custom-provider",
                busy,
            );
        }
        tree.add_password_input(
            pi,
            format!("{key}.pi.api-key"),
            self.text(T::PiApiKeyValuePlaceholder),
            LogicalRect::new(x, y + 496.0, (width - 104.0).max(1.0), 34.0),
            "settings.pi.api-key",
            busy,
        );
        tree.add_button(
            pi,
            format!("{key}.pi.save"),
            "Save key",
            LogicalRect::new(x + width - 96.0, y + 496.0, 96.0, 34.0),
            "settings.pi.save",
            NodeState {
                disabled: busy
                    || self.selected_pi_credential_provider().is_empty()
                    || self
                        .settings_state
                        .pi_api_key_input
                        .read(cx)
                        .content()
                        .trim()
                        .is_empty(),
                ..NodeState::default()
            },
        );
        if let PiCredentialMutationState::Failed(error) =
            &self.settings_state.pi_credentials_panel.mutation
        {
            tree.add(
                pi,
                format!("{key}.pi.mutation-error"),
                Role::Alert,
                error,
                None,
                LogicalRect::new(x, y + 536.0, width, 28.0),
                NodeState {
                    live: Some(Live::Assertive),
                    ..NodeState::default()
                },
                &[],
                None,
            );
        }
        let registration = tree.add_container(
            parent,
            format!("{key}.chro-cli"),
            Role::Group,
            self.text(T::ChroCliTitle),
            LogicalRect::new(x, y + 360.0, width, 150.0),
        );
        tree.add(
            registration,
            format!("{key}.chro-cli.description"),
            Role::Label,
            self.text(T::ChroCliDescription),
            None,
            LogicalRect::new(x, y + 360.0, width, 44.0),
            NodeState::default(),
            &[],
            None,
        );
        self.append_registration_accessibility(
            tree,
            registration,
            key,
            LogicalRect::new(x, y + 408.0, width, 96.0),
            true,
        );
    }

    fn append_beta_settings_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        key: &str,
        bounds: crate::accessibility::LogicalRect,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        use accesskit::{Action, Role};
        let x = bounds.x;
        let y = bounds.y;
        let width = bounds.width;
        let flags_loading = self.settings_state.feature_flags_panel.load.is_loading();
        let flags = tree.add_container(
            parent,
            format!("{key}.flags"),
            Role::Group,
            self.text(T::BetaFeaturesTitle),
            LogicalRect::new(x, y, width, 248.0),
        );
        for (index, (flag_key, offered, (title, description))) in
            self.beta_rows().into_iter().enumerate()
        {
            let effective = self.feature_flag_enabled(flag_key, offered);
            let item_y = y + 42.0 + index as f64 * 48.0;
            let item = tree.add(
                flags,
                format!("{key}.flags.{flag_key}"),
                Role::Group,
                self.text(title),
                Some(self.text(description).into()),
                LogicalRect::new(x, item_y, width, 44.0),
                NodeState::default(),
                &[],
                None,
            );
            tree.add(
                item,
                format!("{key}.flags.{flag_key}.select"),
                Role::Switch,
                self.text(title),
                Some(if effective { "On" } else { "Off" }.into()),
                LogicalRect::new(x + width - 194.0, item_y + 6.0, 188.0, 32.0),
                NodeState {
                    toggled: Some(effective),
                    disabled: flags_loading,
                    ..NodeState::default()
                },
                &[Action::Click],
                Some(format!(
                    "settings.flag.value:{}:{}",
                    flag_key,
                    if effective { "off" } else { "on" }
                )),
            );
        }
    }

    fn append_developer_settings_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        key: &str,
        bounds: crate::accessibility::LogicalRect,
        cx: &gpui::App,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        use accesskit::{Action, Live, Role};

        let x = bounds.x;
        let y = bounds.y;
        let width = bounds.width.max(1.0);
        if let Some(input) = &self.polish_state.limit_input {
            tree.add_text_input(
                parent,
                format!("{key}.archived-limit"),
                self.text(T::ArchivedWorktreeLimitTitle),
                input.read(cx).content(),
                false,
                LogicalRect::new(x + width - 100.0, y, 80.0, 28.0),
                "settings.archived-limit",
                self.polish_state.limit_loading,
            );
            tree.add(
                parent,
                format!("{key}.archived-limit.description"),
                Role::Label,
                self.text(T::ArchivedWorktreeLimitDescription),
                None,
                LogicalRect::new(x, y + 32.0, width, 80.0),
                NodeState::default(),
                &[],
                None,
            );
        }
        let worktree_y = y + 130.0;
        let cleaning = matches!(
            self.settings_state.worktree_diagnostics_panel.cleanup,
            WorktreeCleanupState::Cleaning
        );
        let loading = matches!(
            self.settings_state.worktree_diagnostics_panel.load,
            WorktreeDiagnosticsLoadState::NotLoaded | WorktreeDiagnosticsLoadState::Loading
        );
        let worktrees = tree.add_container(
            parent,
            format!("{key}.worktrees"),
            Role::Group,
            self.text(T::DeveloperWorktreeTitle),
            LogicalRect::new(x, worktree_y, width, 280.0),
        );
        tree.add_button(
            worktrees,
            format!("{key}.worktrees.reload"),
            self.text(T::ReloadButton),
            LogicalRect::new(x, worktree_y + 6.0, 84.0, 30.0),
            "settings.worktrees.reload",
            NodeState {
                disabled: loading || cleaning,
                ..NodeState::default()
            },
        );
        if let WorktreeDiagnosticsLoadState::Ready(payload) =
            &self.settings_state.worktree_diagnostics_panel.load
        {
            let panel = &self.settings_state.worktree_diagnostics_panel;
            let entries = panel.visible_entries();
            let selected_count = panel.selected_visible_paths().len();
            tree.add(
                worktrees,
                format!("{key}.worktrees.base"),
                Role::Label,
                "Base directory",
                Some(payload.info.base_dir.clone()),
                LogicalRect::new(x + 92.0, worktree_y + 6.0, width - 92.0, 30.0),
                NodeState::default(),
                &[],
                None,
            );
            let projects = panel.projects();
            let mut project_x = x;
            if projects.len() > 1 {
                tree.add_radio_button(
                    worktrees,
                    format!("{key}.worktrees.project.all"),
                    self.locale().text(M::WorktreeFilterAllProjects).to_owned(),
                    LogicalRect::new(project_x, worktree_y + 42.0, 120.0, 26.0),
                    "settings.worktrees.project:",
                    panel.project_filter.is_none(),
                    cleaning,
                );
                project_x += 124.0;
                for (index, project) in projects.iter().enumerate() {
                    let selected = panel.project_filter.as_deref() == Some(project.as_str());
                    tree.add_radio_button(
                        worktrees,
                        format!("{key}.worktrees.project.{index}"),
                        project.clone(),
                        LogicalRect::new(project_x, worktree_y + 42.0, 120.0, 26.0),
                        format!("settings.worktrees.project:{project}"),
                        selected,
                        cleaning,
                    );
                    project_x += 124.0;
                }
            }
            tree.add_toggle(
                worktrees,
                format!("{key}.worktrees.finished-only"),
                self.locale().text(M::WorktreeFilterFinishedOnly).to_owned(),
                LogicalRect::new(project_x, worktree_y + 42.0, 132.0, 26.0),
                "settings.worktrees.finished-only",
                panel.finished_only,
                cleaning,
            );
            tree.add_toggle(
                worktrees,
                format!("{key}.worktrees.select-all"),
                if selected_count == 0 {
                    self.text(T::DeveloperWorktreeSelectAll).to_owned()
                } else {
                    self.text_with(
                        T::DeveloperWorktreeSelectedCount,
                        &[("count", &selected_count.to_string())],
                    )
                },
                LogicalRect::new(x, worktree_y + 74.0, 176.0, 30.0),
                "settings.worktrees.select-all",
                !entries.is_empty() && selected_count == entries.len(),
                cleaning || entries.is_empty(),
            );
            let cleanup_label = if selected_count > 0 {
                self.text_with(
                    T::DeveloperWorktreeCleanupSelected,
                    &[("count", &selected_count.to_string())],
                )
            } else {
                self.text(T::DeveloperWorktreeCleanupAll).into()
            };
            tree.add_button(
                worktrees,
                format!("{key}.worktrees.cleanup"),
                cleanup_label,
                LogicalRect::new(x + 184.0, worktree_y + 74.0, 108.0, 30.0),
                if selected_count > 0 {
                    "settings.worktrees.clean-selected"
                } else {
                    "settings.worktrees.clean-all"
                },
                NodeState {
                    disabled: loading || cleaning || entries.is_empty(),
                    ..NodeState::default()
                },
            );
            let list = tree.add_container(
                worktrees,
                format!("{key}.worktrees.list"),
                Role::List,
                "Disposable worktrees",
                LogicalRect::new(x, worktree_y + 110.0, width, 190.0),
            );
            for (index, entry) in entries.iter().enumerate() {
                let item_y = worktree_y + 112.0 + index as f64 * 44.0;
                let selected = panel.selected_paths.contains(&entry.path);
                let item = tree.add(
                    list,
                    format!("{key}.worktrees.entry.{index}"),
                    Role::ListItem,
                    worktree_entry_label(entry, self.locale()),
                    Some(entry.path.clone()),
                    LogicalRect::new(x, item_y, width, 42.0),
                    NodeState {
                        selected,
                        ..NodeState::default()
                    },
                    &[Action::Click, Action::Focus],
                    Some(format!("settings.worktree.toggle:{}", entry.path)),
                );
                tree.add_button(
                    item,
                    format!("{key}.worktrees.entry.{index}.delete"),
                    format!("Delete {}", entry.name),
                    LogicalRect::new(x + width - 84.0, item_y + 6.0, 78.0, 28.0),
                    format!("settings.worktree.delete:{}", entry.path),
                    NodeState {
                        disabled: cleaning,
                        ..NodeState::default()
                    },
                );
            }
            if entries.is_empty() {
                tree.add(
                    list,
                    format!("{key}.worktrees.empty"),
                    Role::Status,
                    if panel.entries().is_empty() {
                        self.text(T::DeveloperWorktreeEmpty).to_owned()
                    } else {
                        self.locale().text(M::WorktreeFilterEmpty).to_owned()
                    },
                    None,
                    LogicalRect::new(x, worktree_y + 112.0, width, 30.0),
                    NodeState::default(),
                    &[],
                    None,
                );
            }
        }
        let cleanup_feedback = match &self.settings_state.worktree_diagnostics_panel.cleanup {
            WorktreeCleanupState::Succeeded(result) => Some((
                Live::Polite,
                self.text_with(
                    T::DeveloperWorktreeCleanupSuccess,
                    &[
                        ("count", &result.deleted_count.to_string()),
                        ("size", &format_byte_size(result.freed_bytes)),
                    ],
                ),
            )),
            WorktreeCleanupState::Failed(error) => Some((Live::Assertive, error.clone())),
            WorktreeCleanupState::Idle | WorktreeCleanupState::Cleaning => None,
        };
        if let Some((live, message)) = cleanup_feedback {
            tree.add(
                worktrees,
                format!("{key}.worktrees.feedback"),
                Role::Status,
                message,
                None,
                LogicalRect::new(x + 300.0, worktree_y + 42.0, width - 300.0, 30.0),
                NodeState {
                    live: Some(live),
                    ..NodeState::default()
                },
                &[],
                None,
            );
        }
    }

    fn append_onboarding_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        viewport: crate::accessibility::LogicalRect,
        cx: &App,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        use crate::onboarding::{AgentDetection, OnboardingStep};
        use accesskit::{Live, Role};
        let locale = self.locale();

        let dialog_width = 512.0_f64.min((viewport.width - 48.0).max(1.0));
        let dialog_height = 690.0_f64.min((viewport.height - 48.0).max(1.0));
        let x = viewport.x + (viewport.width - dialog_width) * 0.5;
        let y = viewport.y + (viewport.height - dialog_height) * 0.5;
        let welcome_description = crate::onboarding::welcome_description(locale);
        let (title, description) = match self.settings_state.onboarding.step {
            OnboardingStep::Welcome => (
                locale.text(M::OnboardingWelcomeTitle),
                welcome_description.as_str(),
            ),
            OnboardingStep::Agent => (
                locale.text(M::OnboardingAgentTitle),
                locale.text(M::OnboardingAgentSubtitle),
            ),
            OnboardingStep::Capabilities => (
                locale.text(M::OnboardingCapabilitiesTitle),
                locale.text(M::OnboardingCapabilitiesSubtitle),
            ),
            OnboardingStep::Theme => (
                locale.text(M::OnboardingThemeTitle),
                locale.text(M::OnboardingThemeSubtitle),
            ),
            OnboardingStep::Workspace => (
                locale.text(M::OnboardingWorkspaceTitle),
                locale.text(M::OnboardingWorkspaceSubtitle),
            ),
        };
        let dialog = tree.add_modal_container(
            parent,
            "overlay.onboarding",
            Role::Dialog,
            title,
            LogicalRect::new(x, y, dialog_width, dialog_height),
        );
        tree.add_button(
            dialog,
            "overlay.onboarding.close",
            locale.text(M::OnboardingClose),
            LogicalRect::new(x + dialog_width - 40.0, y + 12.0, 28.0, 28.0),
            "onboarding.close",
            NodeState::default(),
        );
        tree.add(
            dialog,
            "overlay.onboarding.heading",
            Role::Heading,
            title,
            Some(description.to_owned()),
            LogicalRect::new(x + 24.0, y + 20.0, dialog_width - 76.0, 58.0),
            NodeState::default(),
            &[],
            None,
        );
        if let Some((index, total)) = self.settings_state.onboarding.step.progress() {
            tree.add(
                dialog,
                "overlay.onboarding.progress",
                Role::Status,
                match locale {
                    Locale::En => format!("Step {} of {total}", index + 1),
                    Locale::Ja => format!("ステップ {} / {total}", index + 1),
                },
                None,
                LogicalRect::new(x + 24.0, y + 78.0, dialog_width - 48.0, 24.0),
                NodeState::default(),
                &[],
                None,
            );
        }

        let content_y = y + 112.0;
        let content_width = (dialog_width - 48.0).max(1.0);
        match self.settings_state.onboarding.step {
            OnboardingStep::Welcome => {
                tree.add(
                    dialog,
                    "overlay.onboarding.welcome.description",
                    Role::Paragraph,
                    welcome_description.as_str(),
                    None,
                    LogicalRect::new(x + 32.0, content_y + 70.0, dialog_width - 64.0, 72.0),
                    NodeState::default(),
                    &[],
                    None,
                );
                tree.add_button(
                    dialog,
                    "overlay.onboarding.get-started",
                    locale.text(M::OnboardingGetStarted),
                    LogicalRect::new(
                        x + (dialog_width - 256.0) * 0.5,
                        content_y + 176.0,
                        256.0,
                        40.0,
                    ),
                    "onboarding.get-started",
                    NodeState::default(),
                );
                if !crate::project_history::read(&self.draft_ui_state).is_empty() {
                    tree.add_button(
                        dialog,
                        "overlay.onboarding.skip-existing",
                        locale.text(M::OnboardingAlreadyConfigured),
                        LogicalRect::new(
                            x + (dialog_width - 200.0) * 0.5,
                            content_y + 228.0,
                            200.0,
                            32.0,
                        ),
                        "onboarding.skip",
                        NodeState::default(),
                    );
                }
            }
            OnboardingStep::Agent => {
                let detection_value = |detection: &AgentDetection| match detection {
                    AgentDetection::Checking => match locale {
                        Locale::En => "Checking".to_owned(),
                        Locale::Ja => "確認中".to_owned(),
                    },
                    AgentDetection::Installed(Some(version)) => match locale {
                        Locale::En => format!("Installed, version {version}"),
                        Locale::Ja => format!("インストール済み、バージョン {version}"),
                    },
                    AgentDetection::Installed(None) => {
                        locale.text(M::OnboardingInstalled).to_owned()
                    }
                    AgentDetection::Missing => locale.text(M::OnboardingNotInstalled).to_owned(),
                };
                tree.add(
                    dialog,
                    "overlay.onboarding.git",
                    Role::Status,
                    self.text(T::WorkspaceGitBadge),
                    Some(detection_value(&self.onboarding_git_detection(cx))),
                    LogicalRect::new(x + 24.0, content_y, content_width, 54.0),
                    NodeState::default(),
                    &[],
                    None,
                );
                let choices = self.onboarding_agent_choices(cx);
                let group = tree.add_container(
                    dialog,
                    "overlay.onboarding.agents",
                    Role::RadioGroup,
                    locale.text(M::OnboardingAgentTitle),
                    LogicalRect::new(x + 24.0, content_y + 64.0, content_width, 210.0),
                );
                for (index, choice) in choices.iter().enumerate() {
                    let suffix = choice.executor.cli_name();
                    tree.add(
                        group,
                        format!("overlay.onboarding.agent.{suffix}"),
                        Role::RadioButton,
                        choice.label,
                        Some(detection_value(&choice.detection)),
                        LogicalRect::new(
                            x + 24.0,
                            content_y + 64.0 + index as f64 * 66.0,
                            content_width,
                            58.0,
                        ),
                        NodeState {
                            toggled: Some(
                                self.settings_state.onboarding.selected_executor
                                    == Some(choice.executor),
                            ),
                            ..NodeState::default()
                        },
                        &[accesskit::Action::Click, accesskit::Action::Focus],
                        Some(format!("onboarding.agent:{suffix}")),
                    );
                    if matches!(choice.detection, AgentDetection::Missing) {
                        tree.add_button(
                            group,
                            format!("overlay.onboarding.agent.{suffix}.guide"),
                            match locale {
                                Locale::En => format!("Open {} install guide", choice.label),
                                Locale::Ja => {
                                    format!("{} のインストールガイドを開く", choice.label)
                                }
                            },
                            LogicalRect::new(
                                x + dialog_width - 138.0,
                                content_y + 77.0 + index as f64 * 66.0,
                                106.0,
                                32.0,
                            ),
                            format!("onboarding.agent-guide:{suffix}"),
                            NodeState::default(),
                        );
                    }
                }
                if let Some(error) = self.agents.read(cx).install_status().error() {
                    tree.add(
                        dialog,
                        "overlay.onboarding.agent-detection-error",
                        Role::Alert,
                        match locale {
                            Locale::En => "Agent detection failed",
                            Locale::Ja => "エージェントが見つかりませんでした",
                        },
                        Some(error.to_owned()),
                        LogicalRect::new(x + 24.0, content_y + 280.0, content_width - 90.0, 42.0),
                        NodeState {
                            live: Some(Live::Assertive),
                            ..NodeState::default()
                        },
                        &[],
                        None,
                    );
                    tree.add_button(
                        dialog,
                        "overlay.onboarding.agent-retry",
                        self.text(T::FileTreeRetry),
                        LogicalRect::new(x + dialog_width - 90.0, content_y + 284.0, 58.0, 30.0),
                        "onboarding.agent-retry",
                        NodeState::default(),
                    );
                }
            }
            OnboardingStep::Capabilities => {
                use crate::onboarding::CapabilityAction;
                let selection = self.settings_state.onboarding.capabilities;
                let actions = self.onboarding_capability_actions();
                let card_x = x + 24.0 + 54.0;
                let card_width = (content_width - 54.0 - 16.0).max(1.0);
                tree.add_toggle(
                    dialog,
                    "overlay.onboarding.capability.skill",
                    locale.text(M::OnboardingSkillTitle),
                    LogicalRect::new(x + dialog_width - 76.0, content_y + 16.0, 36.0, 20.0),
                    "onboarding.capability:skill",
                    selection.skill,
                    false,
                );
                if selection.skill {
                    self.append_skill_accessibility(
                        tree,
                        dialog,
                        "overlay.onboarding",
                        LogicalRect::new(card_x, content_y + 92.0, card_width, 48.0),
                        !actions.contains(&CapabilityAction::InstallSkill),
                    );
                }
                let command_y = content_y + if selection.skill { 172.0 } else { 116.0 };
                tree.add_toggle(
                    dialog,
                    "overlay.onboarding.capability.command",
                    locale.text(M::OnboardingCommandTitle),
                    LogicalRect::new(x + dialog_width - 76.0, command_y + 16.0, 36.0, 20.0),
                    "onboarding.capability:command",
                    selection.command,
                    false,
                );
                if selection.command {
                    self.append_registration_accessibility(
                        tree,
                        dialog,
                        "overlay.onboarding",
                        LogicalRect::new(card_x, command_y + 76.0, card_width, 56.0),
                        !actions.contains(&CapabilityAction::RegisterCommand),
                    );
                }
            }
            OnboardingStep::Theme => {
                let themes = tree.add_container(
                    dialog,
                    "overlay.onboarding.themes",
                    Role::RadioGroup,
                    self.text(T::EditorThemeTitle),
                    LogicalRect::new(x + 24.0, content_y + 24.0, content_width, 150.0),
                );
                for (index, (suffix, label, mode)) in [
                    (
                        "dark",
                        self.text(T::AppearanceThemeDark),
                        ui_core::ThemeMode::Dark,
                    ),
                    (
                        "light",
                        self.text(T::AppearanceThemeLight),
                        ui_core::ThemeMode::Light,
                    ),
                    (
                        "system",
                        self.text(T::AppearanceThemeSystem),
                        ui_core::ThemeMode::System,
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    tree.add_radio_button(
                        themes,
                        format!("overlay.onboarding.theme.{suffix}"),
                        label,
                        LogicalRect::new(
                            x + 24.0 + index as f64 * (content_width / 3.0),
                            content_y + 24.0,
                            content_width / 3.0 - 8.0,
                            132.0,
                        ),
                        format!("onboarding.theme:{suffix}"),
                        self.settings_state.app_settings.appearance.theme == mode,
                        false,
                    );
                }
            }
            OnboardingStep::Workspace => {
                tree.add_button(
                    dialog,
                    "overlay.onboarding.open-workspace",
                    if self.settings_state.onboarding.workspace_open_pending {
                        locale.text(M::OnboardingOpeningProject)
                    } else {
                        locale.text(M::OnboardingOpenFolder)
                    },
                    LogicalRect::new(x + 24.0, content_y + 36.0, content_width, 76.0),
                    "onboarding.open-workspace",
                    NodeState {
                        disabled: self.settings_state.onboarding.workspace_open_pending,
                        ..NodeState::default()
                    },
                );
            }
        }

        if let Some(error) = &self.settings_state.onboarding.error {
            tree.add(
                dialog,
                "overlay.onboarding.error",
                Role::Alert,
                match locale {
                    Locale::En => "Setup error",
                    Locale::Ja => "セットアップエラー",
                },
                Some(error.clone()),
                LogicalRect::new(x + 24.0, y + dialog_height - 118.0, content_width, 38.0),
                NodeState {
                    live: Some(Live::Assertive),
                    ..NodeState::default()
                },
                &[],
                None,
            );
        }
        if self.settings_state.onboarding.step != OnboardingStep::Welcome {
            let pending = self.settings_state.onboarding.agent_save_pending
                || self.settings_state.onboarding.capability_setup_pending
                || self.settings_state.onboarding.workspace_open_pending;
            let capabilities = self.settings_state.onboarding.step == OnboardingStep::Capabilities;
            tree.add_button(
                dialog,
                "overlay.onboarding.back",
                locale.text(M::OnboardingBack),
                LogicalRect::new(x + 24.0, y + dialog_height - 58.0, 72.0, 34.0),
                "onboarding.back",
                NodeState {
                    disabled: pending,
                    ..NodeState::default()
                },
            );
            if self.settings_state.onboarding.step != OnboardingStep::Workspace {
                tree.add_button(
                    dialog,
                    "overlay.onboarding.skip",
                    locale.text(M::OnboardingSkip),
                    LogicalRect::new(x + 104.0, y + dialog_height - 58.0, 72.0, 34.0),
                    "onboarding.skip",
                    NodeState {
                        disabled: pending,
                        ..NodeState::default()
                    },
                );
                tree.add_button(
                    dialog,
                    "overlay.onboarding.continue",
                    if self.settings_state.onboarding.agent_save_pending {
                        locale.text(M::OnboardingSaving)
                    } else if capabilities && !self.onboarding_capability_actions().is_empty() {
                        locale.text(M::OnboardingSetUpAndContinue)
                    } else {
                        locale.text(M::OnboardingContinue)
                    },
                    LogicalRect::new(
                        x + dialog_width - 116.0,
                        y + dialog_height - 58.0,
                        92.0,
                        34.0,
                    ),
                    "onboarding.continue",
                    NodeState {
                        disabled: pending
                            || (capabilities && self.onboarding_capability_busy())
                            || (self.settings_state.onboarding.step == OnboardingStep::Agent
                                && self.settings_state.onboarding.selected_executor.is_none()),
                        ..NodeState::default()
                    },
                );
            }
        }
    }

    fn append_title_bar_more_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        viewport: crate::accessibility::LogicalRect,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        use accesskit::Role;

        let width = 220.0;
        let height = 8.0 + 2.0 * 30.0;
        let more_right = viewport.width
            - 8.0
            - 12.0
            - 4.0
            - 24.0
            - 8.0
            - if self.edge_enabled() { 32.0 } else { 0.0 };
        let x = (more_right - width).max(viewport.x);
        let y = f64::from(TOP_BAR_HEIGHT) + 2.0;
        let menu = tree.add_modal_container(
            parent,
            "overlay.title-bar-more",
            Role::Menu,
            self.text(T::MoreActions),
            LogicalRect::new(x, y, width, height),
        );
        for (index, (key, label, value)) in [
            (
                "release-notes",
                self.text(T::ReleaseNotesTitle),
                Some(format!("v{}", crate::product::version())),
            ),
            ("feedback", self.text(T::Feedback), None),
        ]
        .into_iter()
        .enumerate()
        {
            tree.add(
                menu,
                format!("overlay.title-bar-more.{key}"),
                Role::MenuItem,
                label,
                value,
                LogicalRect::new(x + 4.0, y + 4.0 + index as f64 * 30.0, width - 8.0, 30.0),
                NodeState::default(),
                &[accesskit::Action::Click, accesskit::Action::Focus],
                Some(format!("title-bar-more.{key}")),
            );
        }
    }

    fn append_registration_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        key: &str,
        bounds: crate::accessibility::LogicalRect,
        show_primary: bool,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        let native = &self.cli_registration;
        let status_text = if let Some(status) = &native.value {
            let mut text = self
                .text(crate::agent_status::attention(status).label())
                .to_owned();
            for detail in [
                status.command_path.as_ref(),
                native.error.as_ref().or(status.detail.as_ref()),
            ]
            .into_iter()
            .flatten()
            {
                text.push_str(&format!("; {detail}"));
            }
            text
        } else if native.loading {
            self.text(T::ChroCliChecking).into()
        } else {
            native
                .error
                .clone()
                .unwrap_or_else(|| self.text(T::ChroCliStateUnsupported).into())
        };
        let row = tree.add(
            parent,
            format!("{key}.registration"),
            accesskit::Role::Group,
            self.text(T::ChroCliCommandLabel),
            Some(status_text),
            bounds,
            NodeState {
                busy: native.busy || native.loading,
                ..NodeState::default()
            },
            &[],
            None,
        );
        if let Some(status) = &native.value {
            if let Some(action) = crate::agent_status::attention(status)
                .primary()
                .filter(|_| show_primary)
            {
                tree.add_button(
                    row,
                    format!("{key}.registration.install"),
                    self.text(action),
                    LogicalRect::new(bounds.x, bounds.y + 28.0, 80.0, 24.0),
                    "agent-registration.install",
                    NodeState {
                        disabled: native.busy,
                        busy: native.busy,
                        ..NodeState::default()
                    },
                );
            }
            if crate::agent_status::can_remove(status) {
                tree.add_button(
                    row,
                    format!("{key}.registration.remove"),
                    self.text(T::ChroCliRemove),
                    LogicalRect::new(bounds.x + 88.0, bounds.y + 28.0, 80.0, 24.0),
                    "agent-registration.remove",
                    NodeState {
                        disabled: native.busy,
                        busy: native.busy,
                        ..NodeState::default()
                    },
                );
            }
        }
    }

    fn append_skill_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        key: &str,
        bounds: crate::accessibility::LogicalRect,
        show_install: bool,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        let native = &self.agent_skill;
        let state = crate::agent_status::skill_state(native.value.as_ref());
        let mut text = format!(
            "chro skill; {}; {}",
            crate::agent_status::SKILL_DESCRIPTION,
            self.text(if native.value.is_none() && native.loading {
                T::AgentSkillChecking
            } else {
                state.label()
            })
        );
        if let Some(report) = &native.value {
            if state == crate::agent_status::SkillState::Installed {
                text.push_str(&format!("; {}", report.skill));
            }
            for target in report
                .targets
                .iter()
                .filter(|target| target.outcome == "conflict")
            {
                text.push_str(&format!(
                    "; {}: {}{}",
                    target.harness,
                    target.path,
                    target
                        .detail
                        .as_ref()
                        .map(|detail| format!(": {detail}"))
                        .unwrap_or_default()
                ));
            }
        }
        if let Some(error) = &native.error {
            text.push_str(&format!("; {error}"));
        }
        let row = tree.add(
            parent,
            format!("{key}.skill"),
            accesskit::Role::Group,
            "Agent skill",
            Some(text),
            bounds,
            NodeState {
                busy: native.busy || native.loading,
                ..NodeState::default()
            },
            &[],
            None,
        );
        if let Some(action) = state.primary().filter(|_| show_install) {
            tree.add_button(
                row,
                format!("{key}.skill.install"),
                self.text(action),
                LogicalRect::new(bounds.x + bounds.width - 80.0, bounds.y + 48.0, 80.0, 24.0),
                "agent-skill.install",
                NodeState {
                    disabled: native.busy,
                    busy: native.busy,
                    ..NodeState::default()
                },
            );
        }
    }

    fn append_cli_status_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        viewport: crate::accessibility::LogicalRect,
        cx: &App,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        use accesskit::{Live, Role};

        let width = 320.0;
        let anchor = self.cli_status_anchor.get();
        let x = (f64::from(f32::from(anchor.right())) - width).max(viewport.x);
        let y = f64::from(f32::from(anchor.bottom())) + 4.0;
        let height = (viewport.height - y - 4.0).max(0.0);
        let dialog = tree.add_modal_container(
            parent,
            "overlay.cli-status",
            Role::Dialog,
            "Agent status",
            LogicalRect::new(x, y, width, height),
        );
        tree.add_button(
            dialog,
            "overlay.cli-status.refresh",
            Locale::En.original_text(T::AgentsCliStatusRefresh),
            LogicalRect::new(x + width - 28.0, y + 6.0, 20.0, 20.0),
            "cli-status.refresh",
            NodeState {
                busy: self.agents.read(cx).cli_status().is_loading(),
                ..NodeState::default()
            },
        );

        let list = tree.add_container(
            dialog,
            "overlay.cli-status.list",
            Role::List,
            "Agent status",
            LogicalRect::new(x + 4.0, y + 40.0, width - 8.0, height - 44.0),
        );
        let Some(status) = self.agents.read(cx).cli_status().status() else {
            tree.add(
                list,
                "overlay.cli-status.state",
                Role::Status,
                if self.agents.read(cx).cli_status().is_loading() {
                    "Probing CLIs…"
                } else {
                    "No data."
                },
                None,
                LogicalRect::new(x + 12.0, y + 48.0, width - 24.0, 44.0),
                NodeState {
                    live: Some(Live::Polite),
                    ..NodeState::default()
                },
                &[],
                None,
            );
            return;
        };

        tree.add(
            list,
            "overlay.cli-status.chro",
            Role::ListItem,
            "chro",
            Some(format!(
                "server {}; latest: {}",
                status.server_version,
                status.latest_release.as_deref().unwrap_or("unknown")
            )),
            LogicalRect::new(x + 8.0, y + 44.0, width - 16.0, 76.0),
            NodeState::default(),
            &[],
            None,
        );
        tree.add_button(
            list,
            "overlay.cli-status.chro.releases",
            "chro releases",
            LogicalRect::new(x + 62.0, y + 49.0, 16.0, 16.0),
            "cli-status.chro-releases",
            NodeState::default(),
        );
        self.append_registration_accessibility(
            tree,
            list,
            "overlay.cli-status",
            LogicalRect::new(x + 28.0, y + 84.0, width - 40.0, 88.0),
            true,
        );
        self.append_skill_accessibility(
            tree,
            list,
            "overlay.cli-status",
            LogicalRect::new(x + 8.0, y + 176.0, width - 16.0, 110.0),
            true,
        );
        for (index, agent) in status.agents.iter().enumerate() {
            let (label, has_guide) = match BaseCodingAgent::from_cli_name(&agent.name) {
                Some(executor) => (self.executor_option_label(executor), true),
                None => (agent.name.as_str(), false),
            };
            let value = agent.version.as_deref().unwrap_or(if agent.found {
                "version n/a"
            } else {
                "not found"
            });
            let row_y = y + 292.0 + index as f64 * 76.0;
            tree.add(
                list,
                format!("overlay.cli-status.agent.{}", agent.name),
                Role::ListItem,
                label,
                Some(format!(
                    "{value}; {}{}{}",
                    if agent.found { "" } else { &agent.install_hint },
                    agent
                        .path
                        .as_ref()
                        .filter(|_| agent.found)
                        .map(|path| format!("; path: {path}"))
                        .unwrap_or_default(),
                    agent
                        .source
                        .as_ref()
                        .filter(|_| agent.found)
                        .map(|source| format!("; source: {source}"))
                        .unwrap_or_default(),
                )),
                LogicalRect::new(x + 8.0, row_y, width - 16.0, 70.0),
                NodeState::default(),
                &[],
                None,
            );
            if has_guide {
                tree.add_button(
                    list,
                    format!("overlay.cli-status.agent.{}.guide", agent.name),
                    format!("{label} install guide"),
                    LogicalRect::new(x + 80.0, row_y + 3.0, 16.0, 16.0),
                    format!("cli-status.agent-guide:{}", agent.name),
                    NodeState::default(),
                );
            }
        }
    }

    fn append_feedback_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        viewport: crate::accessibility::LogicalRect,
        cx: &gpui::App,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        use accesskit::{Live, Role};

        let width = 320.0;
        let height = if self.feedback_category.is_some() {
            430.0
        } else {
            196.0
        };
        let x = (viewport.width - 74.0 - width).max(viewport.x);
        let y = f64::from(TOP_BAR_HEIGHT) + 2.0;
        let dialog = tree.add_modal_container(
            parent,
            "overlay.feedback",
            Role::Dialog,
            self.feedback_category
                .map(|category| self.text(category.title_key()))
                .unwrap_or_else(|| self.text(T::Feedback)),
            LogicalRect::new(x, y, width, height),
        );
        tree.add_button(
            dialog,
            "overlay.feedback.close",
            self.text(T::FeedbackComposeClose),
            LogicalRect::new(x + width - 30.0, y + 6.0, 22.0, 22.0),
            "feedback.close",
            NodeState::default(),
        );

        if self.feedback_category.is_none() {
            for (index, category) in FeedbackCategory::ALL.into_iter().enumerate() {
                tree.add(
                    dialog,
                    format!("overlay.feedback.category.{}", category.api_value()),
                    Role::Button,
                    self.text(category.title_key()),
                    Some(self.text(category.description_key()).to_string()),
                    LogicalRect::new(x + 4.0, y + 38.0 + index as f64 * 48.0, width - 8.0, 46.0),
                    NodeState::default(),
                    &[accesskit::Action::Click, accesskit::Action::Focus],
                    Some(format!("feedback.category:{}", category.api_value())),
                );
            }
            tree.add_button(
                dialog,
                "overlay.feedback.follow-x",
                self.text(T::FeedbackFollowX),
                LogicalRect::new(x + 4.0, y + height - 34.0, width - 8.0, 30.0),
                "feedback.follow-x",
                NodeState::default(),
            );
            return;
        }

        tree.add_button(
            dialog,
            "overlay.feedback.back",
            self.text(T::FeedbackComposeBack),
            LogicalRect::new(x + 8.0, y + 6.0, 22.0, 22.0),
            "feedback.back",
            NodeState::default(),
        );
        tree.add_text_input(
            dialog,
            "overlay.feedback.message",
            self.text(T::FeedbackComposePlaceholder),
            self.feedback_input.read(cx).content().to_owned(),
            true,
            LogicalRect::new(x + 8.0, y + 46.0, width - 16.0, 112.0),
            "feedback.input",
            self.feedback_sending,
        );
        tree.add_toggle(
            dialog,
            "overlay.feedback.diagnostics",
            self.text(T::FeedbackIncludeDiagnostics),
            LogicalRect::new(x + 8.0, y + 166.0, width - 16.0, 56.0),
            "feedback.diagnostics",
            self.feedback_include_diagnostics,
            self.feedback_sending,
        );
        if let Some(error) = &self.feedback_error {
            tree.add(
                dialog,
                "overlay.feedback.error",
                Role::Alert,
                self.text(T::FeedbackError),
                Some(error.clone()),
                LogicalRect::new(x + 8.0, y + height - 86.0, width - 110.0, 40.0),
                NodeState {
                    live: Some(Live::Assertive),
                    ..NodeState::default()
                },
                &[],
                None,
            );
        }
        let can_send =
            !self.feedback_input.read(cx).content().trim().is_empty() && !self.feedback_sending;
        tree.add_button(
            dialog,
            "overlay.feedback.send",
            if self.feedback_sending {
                self.text(T::FeedbackSending)
            } else {
                self.text(T::FeedbackSend)
            },
            LogicalRect::new(x + width - 104.0, y + height - 40.0, 96.0, 28.0),
            "feedback.send",
            NodeState {
                disabled: !can_send,
                ..NodeState::default()
            },
        );
    }

    fn append_release_notes_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        viewport: crate::accessibility::LogicalRect,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        use accesskit::Role;

        let dialog_width = 560.0_f64.min((viewport.width - 48.0).max(1.0));
        let dialog_height = (viewport.height * 0.8).max(1.0);
        let x = viewport.x + (viewport.width - dialog_width) * 0.5;
        let y = viewport.y + (viewport.height - dialog_height) * 0.5;
        let dialog = tree.add_modal_container(
            parent,
            "overlay.release-notes",
            Role::Dialog,
            self.text(T::ReleaseNotesTitle),
            LogicalRect::new(x, y, dialog_width, dialog_height),
        );
        tree.add(
            dialog,
            "overlay.release-notes.version",
            Role::Heading,
            self.text(T::ReleaseNotesTitle),
            Some(format!("v{}", crate::product::version())),
            LogicalRect::new(x + 20.0, y + 12.0, dialog_width - 120.0, 32.0),
            NodeState::default(),
            &[],
            None,
        );
        if !matches!(self.updater.view, crate::updater::UpdateView::Disabled) {
            tree.add_button(
                dialog,
                "overlay.release-notes.check",
                self.text(T::ReleaseCheckAction),
                LogicalRect::new(x + dialog_width - 164.0, y + 14.0, 116.0, 28.0),
                "release-notes.check",
                NodeState::default(),
            );
        }
        tree.add_button(
            dialog,
            "overlay.release-notes.close",
            self.text(T::CommandPaletteCloseAction),
            LogicalRect::new(x + dialog_width - 36.0, y + 14.0, 24.0, 24.0),
            "release-notes.close",
            NodeState::default(),
        );
        let list = tree.add_container(
            dialog,
            "overlay.release-notes.list",
            Role::List,
            self.text(T::ReleaseNotesTitle),
            LogicalRect::new(
                x + 20.0,
                y + 56.0,
                dialog_width - 40.0,
                dialog_height - 72.0,
            ),
        );
        let mut row = 0usize;
        for (release_index, release) in crate::changelog::releases().iter().enumerate() {
            tree.add(
                list,
                format!("overlay.release-notes.release.{release_index}"),
                Role::Heading,
                format!("Version {}", release.version.trim_start_matches('v')),
                crate::changelog::is_current_version(&release.version)
                    .then(|| "Current version".to_owned()),
                LogicalRect::new(
                    x + 20.0,
                    y + 60.0 + row as f64 * 28.0,
                    dialog_width - 40.0,
                    26.0,
                ),
                NodeState::default(),
                &[],
                None,
            );
            row += 1;
            for (note_index, note) in release.notes.iter().enumerate() {
                tree.add(
                    list,
                    format!("overlay.release-notes.release.{release_index}.note.{note_index}"),
                    Role::ListItem,
                    note,
                    None,
                    LogicalRect::new(
                        x + 30.0,
                        y + 60.0 + row as f64 * 28.0,
                        dialog_width - 50.0,
                        26.0,
                    ),
                    NodeState::default(),
                    &[],
                    None,
                );
                row += 1;
            }
        }
    }

    fn append_recovery_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        viewport: crate::accessibility::LogicalRect,
        content: RecoveryAccessibilityContent<'_>,
    ) -> &'static str {
        use crate::accessibility::{LogicalRect, NodeState};
        use accesskit::Role;

        let width = viewport.width.clamp(1.0, 520.0);
        let height = viewport.height.clamp(1.0, 440.0);
        let x = viewport.x + (viewport.width - width) * 0.5;
        let y = viewport.y + (viewport.height - height) * 0.5;
        let dialog = tree.add_modal_container(
            parent,
            "overlay.recovery",
            Role::AlertDialog,
            content.title,
            LogicalRect::new(x, y, width, height),
        );
        tree.add(
            dialog,
            "overlay.recovery.description",
            Role::Label,
            content.description,
            None,
            LogicalRect::new(x + 20.0, y + 48.0, width - 40.0, 48.0),
            NodeState::default(),
            &[],
            None,
        );
        tree.add(
            dialog,
            "overlay.recovery.details",
            Role::Document,
            self.text(T::ErrorBoundaryDetails),
            Some(truncate_diagnostic_report(content.details, 12_000)),
            LogicalRect::new(x + 20.0, y + 108.0, width - 40.0, 220.0),
            NodeState::default(),
            &[],
            None,
        );

        let mut action_x = x + 20.0;
        if content.retry {
            tree.add_button(
                dialog,
                "overlay.recovery.retry",
                self.text(T::ErrorBoundaryRetry),
                LogicalRect::new(action_x, y + height - 52.0, 84.0, 32.0),
                "recovery.retry",
                NodeState::default(),
            );
            action_x += 92.0;
        } else {
            tree.add_button(
                dialog,
                "overlay.recovery.continue",
                self.text(T::RecoveryContinue),
                LogicalRect::new(action_x, y + height - 52.0, 82.0, 32.0),
                "recovery.continue",
                NodeState::default(),
            );
            action_x += 90.0;
        }
        tree.add_button(
            dialog,
            "overlay.recovery.home",
            self.text(T::ErrorBoundaryGoHome),
            LogicalRect::new(action_x, y + height - 52.0, 82.0, 32.0),
            "recovery.home",
            NodeState::default(),
        );
        action_x += 90.0;
        tree.add_button(
            dialog,
            "overlay.recovery.reload",
            self.text(T::ErrorBoundaryReload),
            LogicalRect::new(action_x, y + height - 52.0, 72.0, 32.0),
            "recovery.reload",
            NodeState::default(),
        );
        tree.add_button(
            dialog,
            "overlay.recovery.export",
            self.text(T::RecoveryExportDiagnostics),
            LogicalRect::new(x + width - 276.0, y + height - 92.0, 148.0, 32.0),
            "recovery.export-diagnostics",
            NodeState::default(),
        );
        tree.add_button(
            dialog,
            "overlay.recovery.copy",
            self.text(T::CopyMessage),
            LogicalRect::new(x + width - 120.0, y + height - 92.0, 100.0, 32.0),
            "recovery.copy",
            NodeState::default(),
        );

        if content.retry {
            "overlay.recovery.retry"
        } else {
            "overlay.recovery.continue"
        }
    }

    pub(super) fn accessibility_snapshot(
        &self,
        window: &Window,
        cx: &gpui::App,
    ) -> crate::accessibility::AccessibilitySnapshot {
        use crate::accessibility::{LogicalRect, NodeState, SnapshotBuilder};
        use accesskit::{Action, Live, Role};

        let viewport = window.viewport_size();
        let width = viewport.width.to_f64().max(1.0);
        let height = viewport.height.to_f64().max(1.0);
        let mut tree = SnapshotBuilder::new("Chro", LogicalRect::new(0.0, 0.0, width, height))
            .with_scale_factor(f64::from(window.scale_factor()))
            .with_laid_out(self.painted_accessibility.laid_out_bounds());
        let root = tree.root();
        let full_viewport = LogicalRect::new(0.0, 0.0, width, height);

        // A render failure replaces the entire visual tree. Publish only the
        // recovery dialog so screen readers cannot navigate controls that are
        // no longer visible behind the error boundary.
        if let Some(failure) = &self.render_failure {
            let focus = self.append_recovery_accessibility(
                &mut tree,
                root,
                full_viewport,
                RecoveryAccessibilityContent {
                    title: self.text(T::ErrorBoundaryTitle),
                    description: self.text(T::RecoveryRenderDescription),
                    details: &failure.details,
                    retry: true,
                },
            );
            tree.set_focus(focus);
            return tree.finish();
        }

        // Developer "Run again" deliberately presents onboarding above the
        // still-open Settings dialog. Publish the topmost modal rather than
        // returning the obscured Settings tree to assistive clients.
        if self.settings_state.settings_modal_open && !self.settings_state.onboarding.open {
            let modal_width = width.min(1280.0);
            let modal_height = (height * 0.9).max(1.0);
            let modal_x = (width - modal_width) * 0.5;
            let modal_y = (height - modal_height) * 0.5;
            let modal_bounds = LogicalRect::new(modal_x, modal_y, modal_width, modal_height);
            let settings = tree.add_modal_container(
                root,
                "overlay.settings",
                Role::Dialog,
                self.text(T::SettingsTitle),
                modal_bounds,
            );
            tree.add_button(
                settings,
                "overlay.settings.close",
                self.text(T::CommandPaletteCloseAction),
                LogicalRect::new(modal_x + modal_width - 42.0, modal_y + 14.0, 28.0, 28.0),
                "settings.modal.close",
                NodeState::default(),
            );
            let sections = crate::settings_view::SettingsSection::ALL;
            let mut focused_section = "general";
            for (index, (section, control, _)) in sections.into_iter().enumerate() {
                if self.settings_state.settings_section == section {
                    focused_section = control;
                }
                tree.add_button(
                    settings,
                    format!("overlay.settings.section.{control}"),
                    section.label(self.locale()),
                    LogicalRect::new(
                        modal_x + 12.0,
                        modal_y + 12.0 + index as f64 * 34.0,
                        196.0,
                        30.0,
                    ),
                    format!("settings.section:{control}"),
                    NodeState {
                        selected: self.settings_state.settings_section == section,
                        ..NodeState::default()
                    },
                );
            }
            self.append_settings_accessibility(
                &mut tree,
                settings,
                "overlay.settings.content",
                LogicalRect::new(
                    modal_x + 220.0,
                    modal_y,
                    (modal_width - 220.0).max(1.0),
                    modal_height,
                ),
                cx,
            );
            let focus_key = format!("overlay.settings.section.{focused_section}");
            tree.set_fallback_focus_control(self.accessibility_focus_control.as_deref());
            tree.set_default_focus(&focus_key);
            return tree.finish();
        }

        let top_height = f64::from(TOP_BAR_HEIGHT);
        let left_width = if self.pane_maximized || self.workspace.chrome.left_dock.collapsed {
            0.0
        } else {
            f64::from(self.workspace.chrome.left_dock.width).min(width * 0.45)
        };
        let right_width = if self.pane_maximized || self.workspace.chrome.right_dock.collapsed {
            0.0
        } else {
            f64::from(self.workspace.chrome.right_dock.width).min(width * 0.45)
        };
        let toolbar = tree.add_container(
            root,
            "workspace.toolbar",
            Role::Toolbar,
            "Workspace controls",
            self.laid_out_region(regions::Region::TopBar, cx)
                .unwrap_or(LogicalRect::new(0.0, 0.0, width, top_height)),
        );
        // These rectangles follow the real flex layout instead of placing an
        // abstract row at the left edge. macOS assistive clients are allowed
        // to synthesize a pointer press at an AX node's bounds, so approximate
        // geometry can otherwise activate an unrelated tab-bar control.
        use super::render::titlebar;
        let left_hidden = titlebar::left_hidden(
            self.workspace.chrome.left_dock.collapsed,
            self.pane_maximized,
        );
        let inset = if self.platform() == ui_core::host::Platform::Mac {
            titlebar::MAC_INSET
        } else {
            titlebar::OTHER_INSET
        };
        let left_x = f64::from(inset + titlebar::CONTROL_MARGIN);
        // The search button follows the dock toggle; the history pair follows
        // both (and the inbox while the dock is hidden).
        let command_x = left_x + 24.0 + f64::from(titlebar::GAP);
        let history_x = command_x + 24.0 + 4.0 + 4.0 + if left_hidden { 44.0 } else { 0.0 };
        let button_top = f64::from(titlebar::BUTTON_TOP);
        let right_x =
            width - 8.0 - 12.0 - 4.0 - 24.0 - if self.edge_enabled() { 32.0 } else { 0.0 };
        let more_x = right_x - 32.0;
        let settings_x = more_x - 32.0;
        let agent_x = settings_x - 32.0;
        let toolbar_buttons = [
            (
                "left-dock",
                self.text(T::ToggleSessionListAria),
                "toolbar.left-dock",
                left_x,
                button_top,
                24.0,
            ),
            (
                "command-palette",
                self.text(T::OpenCommandPalette),
                "toolbar.command-palette",
                command_x,
                button_top,
                24.0,
            ),
            (
                "new-session",
                self.text(T::NewChat),
                "toolbar.new-session",
                (left_width + 116.0).min((width - 170.0).max(4.0)),
                top_height + 4.0,
                28.0,
            ),
            (
                "right-dock",
                self.text(T::FilesPanelTitle),
                "toolbar.right-dock",
                right_x,
                button_top,
                24.0,
            ),
            (
                "settings",
                self.text(T::OpenSettingsAria),
                "toolbar.settings",
                settings_x,
                button_top,
                24.0,
            ),
        ];
        for (key, label, control, x, y, size) in toolbar_buttons {
            tree.add_button(
                toolbar,
                format!("workspace.toolbar.{key}"),
                label,
                LogicalRect::new(x, y, size, size),
                control,
                NodeState::default(),
            );
        }

        // The history pair sits right of the dock toggle and stays mounted
        // with nowhere to go, so it is published disabled rather than dropped.
        for (key, label, control, x, enabled) in [
            (
                "navigate-back",
                self.text(T::NavigateBack),
                "toolbar.navigate-back",
                history_x,
                self.can_navigate_back(cx),
            ),
            (
                "navigate-forward",
                self.text(T::NavigateForward),
                "toolbar.navigate-forward",
                history_x + 24.0,
                self.can_navigate_forward(cx),
            ),
        ] {
            tree.add_button(
                toolbar,
                format!("workspace.toolbar.{key}"),
                label,
                LogicalRect::new(x, button_top, 24.0, 24.0),
                control,
                NodeState {
                    disabled: !enabled,
                    ..NodeState::default()
                },
            );
        }

        // The main header uses 24px buttons, 4px row gaps and 4px margins.
        tree.add_button(
            toolbar,
            "workspace.toolbar.more",
            self.text(T::MoreActions),
            LogicalRect::new(more_x, button_top, 24.0, 24.0),
            "toolbar.more",
            NodeState {
                expanded: Some(self.title_bar_more_open),
                ..NodeState::default()
            },
        );
        tree.add_button(
            toolbar,
            "workspace.toolbar.cli-status",
            "Agent status",
            LogicalRect::new(
                f64::from(f32::from(self.cli_status_anchor.get().left())),
                f64::from(f32::from(self.cli_status_anchor.get().top())),
                24.0,
                24.0,
            ),
            "toolbar.cli-status",
            NodeState {
                expanded: Some(self.cli_status_menu_open),
                ..NodeState::default()
            },
        );

        let accessory_right = agent_x - 8.0;
        let updater_accessibility = match &self.updater.view {
            crate::updater::UpdateView::Available(_) => {
                Some((self.text(T::UpdateButtonAvailable).to_string(), false))
            }
            crate::updater::UpdateView::Downloading { percent, .. } => Some((
                self.text_with(
                    T::UpdateButtonDownloading,
                    &[("percent", &percent.round().to_string())],
                ),
                true,
            )),
            crate::updater::UpdateView::Downloaded { .. } => {
                Some((self.text(T::UpdateRestartButton).to_string(), false))
            }
            crate::updater::UpdateView::Installing { .. } => {
                Some((self.text(T::UpdateRestartButton).to_string(), true))
            }
            crate::updater::UpdateView::Error { .. } => {
                Some((self.text(T::UpdateRetryButton).to_string(), false))
            }
            crate::updater::UpdateView::Hidden
            | crate::updater::UpdateView::Checking
            | crate::updater::UpdateView::Disabled => None,
        };
        if let Some((label, disabled)) = updater_accessibility {
            let button_width = (34.0 + label.chars().count() as f64 * 6.0).clamp(58.0, 174.0);
            let update_x = (accessory_right - button_width).max(4.0);
            tree.add_button(
                toolbar,
                "workspace.toolbar.update",
                label,
                LogicalRect::new(update_x, button_top, button_width, 24.0),
                "toolbar.update",
                NodeState {
                    disabled,
                    ..NodeState::default()
                },
            );
        }

        let body_height = (height - top_height).max(1.0);

        if left_width > 0.0 {
            let navigation = tree.add_container(
                root,
                "workspace.sidebar",
                Role::Navigation,
                self.text(T::Projects),
                self.laid_out_region(regions::Region::Sidebar, cx)
                    .unwrap_or(LogicalRect::new(0.0, top_height, left_width, body_height)),
            );
            // The rows the sidebar renders, where it renders them.
            self.append_painted_accessibility(
                &mut tree,
                navigation,
                super::sidebar::SIDEBAR_ACCESSIBILITY_SCOPE,
            );
        }

        let center_x = left_width;
        let center_width = (width - left_width - right_width).max(1.0);
        if self.workspace.active_project().is_none() {
            tree.append_workspace_landing(
                LogicalRect::new(center_x, top_height, center_width, body_height),
                self.locale(),
                self.workspace_landing_in_progress(),
                self.project_open_error.as_deref(),
            );
        }
        let leaves = if self.workspace.active_project().is_some() {
            self.workspace
                .layout
                .leaves()
                .into_iter()
                .filter(|leaf| {
                    !self.pane_maximized || leaf.id == self.workspace.layout.focused_pane_id
                })
                .collect()
        } else {
            Vec::new()
        };
        let pane_width = center_width / leaves.len().max(1) as f64;
        for (pane_index, leaf) in leaves.into_iter().enumerate() {
            let pane_x = center_x + pane_index as f64 * pane_width;
            let pane_key = format!("workspace.pane.{}", leaf.id);
            let pane = tree.add_container(
                root,
                &pane_key,
                Role::Pane,
                "Workspace pane",
                LogicalRect::new(pane_x, top_height, pane_width, body_height),
            );
            // The sole visible pane's strip floats in the title bar; a split
            // pane's strip is the first row of its card.
            let lifted =
                self.tab_strip_placement() == crate::workspace_shell::TabStripPlacement::TitleBar;
            let card_left = if left_width > 0.0 {
                left_width as f32 + PANE_GAP * 2.0
            } else {
                PANE_GAP
            };
            let lane = self
                .title_bar_lane
                .get()
                .and_then(|(left, right)| titlebar::tab_lane(left, right, card_left))
                .map(|(left, width)| (f64::from(left), f64::from(width)));
            let (strip_x, strip_width, strip_y, strip_height) = match (lifted, lane) {
                (true, Some((left, width))) => (left, width, 0.0, top_height),
                (true, None) => (pane_x, pane_width, 0.0, top_height),
                (false, _) => (pane_x, pane_width, top_height, f64::from(TAB_BAR_HEIGHT)),
            };
            let tab_y = strip_y + (strip_height - f64::from(TAB_HEIGHT)) / 2.0;
            let tablist = tree.add_container(
                pane,
                format!("{pane_key}.tabs"),
                Role::TabList,
                "Open tabs",
                LogicalRect::new(strip_x, strip_y, strip_width, strip_height),
            );
            let tab_width = (strip_width / leaf.tabs.len().max(1) as f64)
                .clamp(f64::from(TAB_MIN_WIDTH), f64::from(TAB_MAX_WIDTH));
            for (tab_index, tab) in leaf.tabs.iter().enumerate() {
                let tab_x = strip_x + tab_index as f64 * (tab_width + 2.0);
                tree.add(
                    tablist,
                    format!("{pane_key}.tab.{}", tab.id),
                    Role::Tab,
                    self.tab_display_title(tab),
                    tab.dirty.then(|| self.text(T::TabModified).to_owned()),
                    LogicalRect::new(tab_x, tab_y, tab_width, f64::from(TAB_HEIGHT)),
                    NodeState {
                        selected: leaf.active_tab_id == Some(tab.id),
                        disabled: tab.loading,
                        ..NodeState::default()
                    },
                    &[Action::Click, Action::Focus],
                    Some(format!("tab.activate:{}", tab.id)),
                );
                if !tab.pinned {
                    tree.add_button(
                        tablist,
                        format!("{pane_key}.tab.{}.close", tab.id),
                        format!("Close {}", self.tab_display_title(tab)),
                        LogicalRect::new(tab_x + tab_width - 22.0, tab_y + 5.0, 18.0, 18.0),
                        format!("tab.close:{}", tab.id),
                        NodeState::default(),
                    );
                }
            }

            // A lone pane has nothing to maximize; a maximized pane's restore
            // button follows its lifted tabs.
            let maximize_x = if !lifted {
                Some(pane_x + pane_width - 30.0)
            } else if self.pane_maximized {
                Some(strip_x + leaf.tabs.len() as f64 * (tab_width + 2.0) + 30.0)
            } else {
                None
            };
            if let Some(maximize_x) = maximize_x {
                tree.add_button(
                    pane,
                    format!("{pane_key}.maximize"),
                    self.text(if self.pane_maximized {
                        T::PaneRestore
                    } else {
                        T::PaneMaximize
                    }),
                    LogicalRect::new(maximize_x, tab_y - 1.0, 26.0, 26.0),
                    format!("pane.maximize:{}", leaf.id),
                    NodeState::default(),
                );
            }
            let Some(tab) = leaf
                .active_tab()
                .or_else(|| self.empty_pane_drafts.get(&leaf.id))
            else {
                continue;
            };
            let strip_in_card = if lifted {
                0.0
            } else {
                f64::from(TAB_BAR_HEIGHT)
            };
            let content_y = top_height + strip_in_card;
            let content_height = (body_height - strip_in_card).max(1.0);
            let content_key = format!("{pane_key}.content.{}", tab.id);
            match &tab.kind {
                TabKind::Overview | TabKind::Session { .. }
                    if self.tab_shows_conversation(tab, cx) =>
                {
                    let conversation = tree.add_container(
                        pane,
                        &content_key,
                        Role::Log,
                        self.tab_display_title(tab),
                        self.laid_out_region(regions::Region::Transcript(tab.id), cx)
                            .unwrap_or(LogicalRect::new(
                                pane_x,
                                content_y,
                                pane_width,
                                content_height,
                            )),
                    );
                    // The rows the transcript renders, where it renders them.
                    self.append_painted_accessibility(
                        &mut tree,
                        conversation,
                        &super::conversation::transcript_accessibility_scope(tab.id),
                    );
                    let entries = self.projected_conversation_entries(tab.id, cx);

                    if entries.is_empty() {
                        let (title, detail) =
                            hydration_empty_state_copy(&self.hydration, self.locale());
                        let degraded = matches!(self.hydration, HydrationState::Degraded(_));
                        let status_key = format!("{content_key}.hydration");
                        let status_detail = self
                            .hydration_error()
                            .map(|error| format!("{detail}. {error}"))
                            .unwrap_or_else(|| detail.to_owned());
                        let status_width = (pane_width - 48.0).clamp(1.0, 520.0);
                        let content_center_y = content_y + content_height * 0.5;
                        tree.add(
                            conversation,
                            &status_key,
                            if degraded { Role::Alert } else { Role::Status },
                            title,
                            Some(status_detail),
                            LogicalRect::new(
                                pane_x + (pane_width - status_width) * 0.5,
                                content_center_y - 82.0,
                                status_width,
                                if degraded { 82.0 } else { 54.0 },
                            ),
                            NodeState {
                                live: Some(if degraded {
                                    Live::Assertive
                                } else {
                                    Live::Polite
                                }),
                                ..NodeState::default()
                            },
                            &[],
                            None,
                        );
                        if degraded {
                            tree.add_button(
                                conversation,
                                format!("{status_key}.retry"),
                                "Retry local backend",
                                // The rendered empty-state column is centered
                                // by flexbox. Keep the native action rectangle
                                // on that real button because AppKit may invoke
                                // it by synthesizing a pointer press at AXFrame.
                                LogicalRect::new(
                                    pane_x + (pane_width - 148.0) * 0.5,
                                    content_center_y - 14.0,
                                    148.0,
                                    28.0,
                                ),
                                "backend.retry",
                                NodeState::default(),
                            );
                        }
                    }
                    let composer_y = top_height + body_height - 84.0;
                    let composer_value = self
                        .composers
                        .get(&tab.id)
                        .map(|input| input.read(cx).content().to_owned())
                        .unwrap_or_default();
                    let composer_key = format!("{content_key}.composer");
                    tree.add_text_input(
                        conversation,
                        &composer_key,
                        "Message",
                        composer_value,
                        true,
                        LogicalRect::new(
                            pane_x + 12.0,
                            composer_y,
                            (pane_width - 64.0).max(1.0),
                            72.0,
                        ),
                        format!("composer.input:{}", tab.id),
                        !self.composer_destination_available(tab.id, cx),
                    );
                    self.append_approvals_accessibility(
                        &mut tree,
                        conversation,
                        tab.id,
                        LogicalRect::new(
                            pane_x + 12.0,
                            composer_y - 180.0,
                            pane_width - 24.0,
                            172.0,
                        ),
                        window,
                        cx,
                    );
                    self.append_composer_controls_accessibility(
                        &mut tree,
                        conversation,
                        &content_key,
                        tab.id,
                        (pane_x, composer_y),
                        cx,
                    );
                    let sending = self.tab_is_sending(tab.id, cx);
                    tree.add_button(
                        conversation,
                        format!("{content_key}.composer.action"),
                        if sending {
                            self.text(T::StopButtonLabel)
                        } else {
                            self.text(T::NewSession)
                        },
                        LogicalRect::new(pane_x + pane_width - 44.0, composer_y + 38.0, 32.0, 32.0),
                        if sending {
                            format!("composer.stop:{}", tab.id)
                        } else {
                            format!("composer.submit:{}", tab.id)
                        },
                        NodeState::default(),
                    );
                    if self
                        .composers
                        .get(&tab.id)
                        .is_some_and(|input| input.read(cx).focus_handle().is_focused(window))
                    {
                        tree.set_focus(&composer_key);
                    }
                }
                TabKind::Settings => {
                    let settings = tree.add_container(
                        pane,
                        &content_key,
                        Role::Document,
                        self.text(T::SettingsTitle),
                        LogicalRect::new(pane_x, content_y, pane_width, content_height),
                    );
                    let sections = crate::settings_view::SettingsSection::ALL;
                    for (index, (section, control, _)) in sections.into_iter().enumerate() {
                        tree.add_button(
                            settings,
                            format!("{content_key}.section.{control}"),
                            section.label(self.locale()),
                            LogicalRect::new(
                                pane_x + 8.0,
                                content_y + 8.0 + index as f64 * 34.0,
                                168.0,
                                30.0,
                            ),
                            format!("settings.section:{control}"),
                            NodeState {
                                selected: self.settings_state.settings_section == section,
                                ..NodeState::default()
                            },
                        );
                    }
                    self.append_settings_accessibility(
                        &mut tree,
                        settings,
                        &content_key,
                        LogicalRect::new(
                            pane_x + 220.0,
                            content_y,
                            (pane_width - 220.0).max(1.0),
                            content_height,
                        ),
                        cx,
                    );
                }
                TabKind::File { path, .. } => {
                    let role = match editor_view::detect_document_kind(path, false) {
                        editor_view::DocumentKind::Csv { .. } => Role::Table,
                        editor_view::DocumentKind::Image => Role::Image,
                        _ => Role::Document,
                    };
                    tree.add_container(
                        pane,
                        &content_key,
                        role,
                        self.tab_display_title(tab),
                        LogicalRect::new(pane_x, content_y, pane_width, content_height),
                    );
                }
                TabKind::Terminal { .. } => {
                    tree.add_container(
                        pane,
                        &content_key,
                        Role::Code,
                        self.tab_display_title(tab),
                        LogicalRect::new(pane_x, content_y, pane_width, content_height),
                    );
                }
                TabKind::Browser { url, .. } => {
                    tree.add(
                        pane,
                        &content_key,
                        Role::WebView,
                        self.tab_display_title(tab),
                        url.clone(),
                        LogicalRect::new(pane_x, content_y, pane_width, content_height),
                        NodeState::default(),
                        &[],
                        None,
                    );
                }
                TabKind::Diff { .. } | TabKind::ProjectDiff { .. } => {
                    tree.add_container(
                        pane,
                        &content_key,
                        Role::Document,
                        self.tab_display_title(tab),
                        LogicalRect::new(pane_x, content_y, pane_width, content_height),
                    );
                }
                TabKind::Skills | TabKind::Automations | TabKind::Gallery { .. } => {
                    tree.add_container(
                        pane,
                        &content_key,
                        Role::List,
                        self.tab_display_title(tab),
                        LogicalRect::new(pane_x, content_y, pane_width, content_height),
                    );
                }
                TabKind::Overview | TabKind::Session { .. } => {
                    let overview = tree.add_container(
                        pane,
                        &content_key,
                        Role::Document,
                        self.tab_display_title(tab),
                        LogicalRect::new(pane_x, content_y, pane_width, content_height),
                    );
                    let action_x = pane_x + ((pane_width - 288.0) * 0.5).max(12.0);
                    let action_width = pane_width.clamp(1.0, 288.0);
                    let active_project_id = self
                        .workspace
                        .active_project()
                        .and_then(|project| project.server_project_id);
                    let project_label = active_project_id
                        .and_then(|project_id| {
                            self.sessions
                                .read(cx)
                                .backend_projects()
                                .iter()
                                .find(|project| project.id == project_id)
                        })
                        .map(|project| {
                            if project.is_general {
                                self.text(T::ChatsSection).to_owned()
                            } else {
                                project.name.clone()
                            }
                        })
                        .unwrap_or_else(|| self.text(T::SettingsTabsWorkspace).to_owned());
                    tree.add_button(
                        overview,
                        format!("{content_key}.project-switcher"),
                        project_label,
                        LogicalRect::new(action_x, content_y + 52.0, action_width, 34.0),
                        "overview.project-switcher",
                        NodeState {
                            expanded: Some(self.overview_project_switcher_open),
                            ..NodeState::default()
                        },
                    );
                    let actions = [
                        (
                            "new-session",
                            self.text(T::NewSession),
                            "overview.new-session",
                        ),
                        (
                            "search-files",
                            self.text(T::SearchFilesPlaceholder),
                            "overview.search-files",
                        ),
                        ("skills", self.text(T::HomeSkills), "overview.skills"),
                        (
                            "gallery",
                            self.text(T::WorktreeGalleryTab),
                            "overview.gallery",
                        ),
                    ];
                    for (index, (suffix, label, control)) in actions.into_iter().enumerate() {
                        tree.add_button(
                            overview,
                            format!("{content_key}.{suffix}"),
                            label,
                            LogicalRect::new(
                                action_x,
                                content_y + 104.0 + index as f64 * 36.0,
                                action_width,
                                30.0,
                            ),
                            control,
                            NodeState::default(),
                        );
                    }

                    let mut recent = self
                        .sessions
                        .read(cx)
                        .display_tasks()
                        .tasks
                        .iter()
                        .filter(|task| {
                            active_project_id == Some(task.project_id)
                                && !matches!(task.status, TaskStatus::Cancelled)
                        })
                        .cloned()
                        .collect::<Vec<_>>();
                    recent.sort_by_key(|row| std::cmp::Reverse(row.updated_at));
                    for (index, task) in recent.into_iter().take(8).enumerate() {
                        tree.add_button(
                            overview,
                            format!("{content_key}.recent.{}", task.id),
                            if task.title.trim().is_empty() {
                                self.text(T::HomeUntitledSession)
                            } else {
                                &task.title
                            },
                            LogicalRect::new(
                                action_x,
                                content_y + 268.0 + index as f64 * 34.0,
                                action_width,
                                30.0,
                            ),
                            format!("session.open:{}", task.id),
                            NodeState::default(),
                        );
                    }

                    let composer_y = top_height + body_height - 84.0;
                    let composer_value = self
                        .composers
                        .get(&tab.id)
                        .map(|input| input.read(cx).content().to_owned())
                        .unwrap_or_default();
                    let composer_key = format!("{content_key}.composer");
                    tree.add_text_input(
                        overview,
                        &composer_key,
                        self.text(T::InputPlaceholder),
                        composer_value,
                        true,
                        LogicalRect::new(
                            pane_x + 12.0,
                            composer_y,
                            (pane_width - 64.0).max(1.0),
                            72.0,
                        ),
                        format!("composer.input:{}", tab.id),
                        !self.composer_destination_available(tab.id, cx),
                    );
                    self.append_composer_controls_accessibility(
                        &mut tree,
                        overview,
                        &content_key,
                        tab.id,
                        (pane_x, composer_y),
                        cx,
                    );
                    let sending = self.tab_is_sending(tab.id, cx);
                    tree.add_button(
                        overview,
                        format!("{content_key}.composer.action"),
                        if sending {
                            self.text(T::StopButtonLabel)
                        } else {
                            self.text(T::NewSession)
                        },
                        LogicalRect::new(pane_x + pane_width - 44.0, composer_y + 38.0, 32.0, 32.0),
                        if sending {
                            format!("composer.stop:{}", tab.id)
                        } else {
                            format!("composer.submit:{}", tab.id)
                        },
                        NodeState::default(),
                    );
                    if self
                        .composers
                        .get(&tab.id)
                        .is_some_and(|input| input.read(cx).focus_handle().is_focused(window))
                    {
                        tree.set_focus(&composer_key);
                    }

                    if self.overview_project_switcher_open {
                        let switcher = tree.add_container(
                            overview,
                            format!("{content_key}.project-switcher.dialog"),
                            Role::Dialog,
                            self.text(T::SettingsTabsWorkspace),
                            LogicalRect::new(action_x, content_y + 86.0, 256.0, 320.0),
                        );
                        let input_key = format!("{content_key}.project-switcher.input");
                        tree.add_text_input(
                            switcher,
                            &input_key,
                            self.text(T::HomeSwitchProject),
                            &self.overview_project_switcher_query,
                            false,
                            LogicalRect::new(action_x + 8.0, content_y + 94.0, 240.0, 32.0),
                            "overview.project-search",
                            false,
                        );
                        for (index, project_id) in
                            self.overview_project_targets(cx).into_iter().enumerate()
                        {
                            let Some(project) = self
                                .sessions
                                .read(cx)
                                .backend_projects()
                                .iter()
                                .find(|project| project.id == project_id)
                            else {
                                continue;
                            };
                            tree.add_button(
                                switcher,
                                format!("{content_key}.project-switcher.project.{project_id}"),
                                if project.is_general {
                                    self.text(T::ChatsSection)
                                } else {
                                    &project.name
                                },
                                LogicalRect::new(
                                    action_x + 8.0,
                                    content_y + 132.0 + index as f64 * 34.0,
                                    240.0,
                                    30.0,
                                ),
                                format!("overview.project:{project_id}"),
                                NodeState {
                                    selected: active_project_id == Some(project_id),
                                    ..NodeState::default()
                                },
                            );
                        }
                        tree.set_focus(&input_key);
                    }
                }
                TabKind::Recovery { .. } => {
                    tree.add_container(
                        pane,
                        &content_key,
                        Role::Document,
                        self.tab_display_title(tab),
                        LogicalRect::new(pane_x, content_y, pane_width, content_height),
                    );
                }
            }
        }

        if right_width > 0.0 {
            let right_x = width - right_width;
            let dock = tree.add_container(
                root,
                "workspace.right-dock",
                Role::Complementary,
                "Workspace tools",
                self.laid_out_region(regions::Region::RightDock, cx)
                    .unwrap_or(LogicalRect::new(
                        right_x,
                        top_height,
                        right_width,
                        body_height,
                    )),
            );
            let panels = [
                (
                    Some(RightDockPanel::FileTree),
                    self.text(T::FilesPanelTitle),
                    "file-tree",
                ),
                (
                    Some(RightDockPanel::Search),
                    self.text(T::SearchFilesPlaceholder),
                    "search",
                ),
                (
                    Some(RightDockPanel::SourceControl),
                    self.text(T::SourceControl),
                    "source-control",
                ),
                (None, self.text(T::CaptureBrowser), "browser"),
            ];
            let selected_panel = if self.capture_panel_open {
                None
            } else {
                self.workspace.chrome.right_dock.active_panel
            };
            let tabs = tree.add_container(
                dock,
                "workspace.right-dock.tabs",
                Role::TabList,
                "Workspace tools",
                LogicalRect::new(right_x + 8.0, top_height, right_width - 16.0, 44.0),
            );
            for (index, (panel, label, control)) in panels.into_iter().enumerate() {
                let key = format!("workspace.right-dock.{control}");
                tree.add(
                    tabs,
                    &key,
                    Role::Tab,
                    label,
                    None,
                    LogicalRect::new(
                        right_x + 8.0 + index as f64 * 36.0,
                        top_height + 6.0,
                        30.0,
                        30.0,
                    ),
                    NodeState {
                        selected: selected_panel == panel,
                        ..NodeState::default()
                    },
                    &[Action::Click, Action::Focus],
                    Some(format!("right-panel:{control}")),
                );
                if self.right_panel_segment_focus.is_focused(window)
                    && self.right_panel_focused_index == index
                {
                    tree.set_focus(&key);
                }
            }
            if selected_panel == Some(RightDockPanel::Search) {
                let value = self.file_search_input.read(cx).content().to_string();
                let search_key = "workspace.right-dock.search-input";
                tree.add_text_input(
                    dock,
                    search_key,
                    FILE_SEARCH_PLACEHOLDER,
                    value,
                    false,
                    LogicalRect::new(right_x + 8.0, top_height + 44.0, right_width - 16.0, 32.0),
                    "file-search.input",
                    false,
                );
                if self
                    .file_search_input
                    .read(cx)
                    .focus_handle()
                    .is_focused(window)
                {
                    tree.set_focus(search_key);
                }
            }
            match selected_panel {
                Some(RightDockPanel::FileTree) => self.append_painted_accessibility(
                    &mut tree,
                    dock,
                    super::right_dock::FILE_TREE_ACCESSIBILITY_SCOPE,
                ),
                Some(RightDockPanel::SourceControl) => self.append_painted_accessibility(
                    &mut tree,
                    dock,
                    super::right_dock::SOURCE_CONTROL_ACCESSIBILITY_SCOPE,
                ),
                Some(RightDockPanel::Search) | None => {}
            }
        }

        if self.title_bar_more_open {
            self.append_title_bar_more_accessibility(&mut tree, root, full_viewport);
        }
        if self.cli_status_menu_open {
            self.append_cli_status_accessibility(&mut tree, root, full_viewport, cx);
        }

        if self.workspace.command_palette.open {
            let dialog = tree.add_modal_container(
                root,
                "overlay.command-palette",
                Role::Dialog,
                self.text(T::CommandPaletteOpenAction),
                LogicalRect::new(width * 0.2, 88.0, width * 0.6, (height - 176.0).max(120.0)),
            );
            let value = self.palette_input.read(cx).content().to_string();
            tree.add_text_input(
                dialog,
                "overlay.command-palette.input",
                self.text(T::CommandPalettePlaceholder),
                value,
                false,
                LogicalRect::new(width * 0.2 + 12.0, 100.0, width * 0.6 - 24.0, 36.0),
                "command-palette.input",
                false,
            );
            tree.add_button(
                dialog,
                "overlay.command-palette.dismiss",
                self.text(T::CommandPaletteCloseAction),
                LogicalRect::new(width * 0.8 - 40.0, 96.0, 28.0, 28.0),
                "overlay.dismiss",
                NodeState::default(),
            );
            tree.set_focus("overlay.command-palette.input");
        }

        if self.blocking_confirmation_open() {
            let (removal_title, removal_description, confirm_label, confirm_ready) =
                match &self.polish_state.removal {
                    Some(polish::SessionRemoval::Archive(task)) => (
                        self.text(T::ArchiveRunningTitle).to_string(),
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
                    ),
                    Some(polish::SessionRemoval::Delete { title, plan, .. }) => (
                        self.text(T::DeleteSessionTitle).replace(
                            "{title}",
                            if title.is_empty() {
                                self.text(T::SessionUnresolved)
                            } else {
                                title
                            },
                        ),
                        match plan {
                            Some(Ok(plan)) => polish::delete_description(plan, self.locale()),
                            Some(Err(error)) => error.clone(),
                            None => self.text(T::LoadingMessage).into(),
                        },
                        self.text(T::DeleteButton),
                        matches!(plan, Some(Ok(_))),
                    ),
                    None => (
                        "Confirm destructive action".into(),
                        String::new(),
                        self.text(T::DeleteButton),
                        true,
                    ),
                };
            let dialog = tree.add_modal_container(
                root,
                "overlay.confirmation",
                Role::AlertDialog,
                removal_title,
                LogicalRect::new(width * 0.3, height * 0.32, width * 0.4, 220.0),
            );
            tree.add(
                dialog,
                "overlay.confirmation.description",
                Role::Label,
                removal_description,
                None,
                LogicalRect::new(
                    width * 0.3 + 18.0,
                    height * 0.32 + 50.0,
                    width * 0.4 - 36.0,
                    80.0,
                ),
                NodeState::default(),
                &[],
                None,
            );
            tree.add_button(
                dialog,
                "overlay.confirmation.cancel",
                self.text(T::CancelButtonLabel),
                LogicalRect::new(width * 0.5 - 100.0, height * 0.32 + 164.0, 90.0, 34.0),
                "confirmation.cancel",
                NodeState::default(),
            );
            tree.add_button(
                dialog,
                "overlay.confirmation.confirm",
                confirm_label,
                LogicalRect::new(width * 0.5 + 10.0, height * 0.32 + 164.0, 90.0, 34.0),
                "confirmation.confirm",
                NodeState {
                    disabled: !confirm_ready,
                    ..NodeState::default()
                },
            );
            tree.set_focus(match self.confirmation_focus {
                ConfirmationButton::Cancel => "overlay.confirmation.cancel",
                ConfirmationButton::Confirm => "overlay.confirmation.confirm",
            });
        }

        self.append_resident_overlays_accessibility(&mut tree, root, width);

        if self.feedback_popover_open {
            self.append_feedback_accessibility(&mut tree, root, full_viewport, cx);
        }

        if self.settings_state.onboarding.open {
            self.append_onboarding_accessibility(&mut tree, root, full_viewport, cx);
        }
        if self.release_notes_open {
            self.append_release_notes_accessibility(&mut tree, root, full_viewport);
        }
        let recovery_focus = self.previous_panic_report.as_deref().map(|report| {
            self.append_recovery_accessibility(
                &mut tree,
                root,
                full_viewport,
                RecoveryAccessibilityContent {
                    title: self.text(T::RecoveryPreviousCrashTitle),
                    description: self.text(T::RecoveryPreviousCrashDescription),
                    details: report,
                    retry: false,
                },
            )
        });
        if let Some(toast) = &self.toast {
            tree.add(
                root,
                "overlay.toast",
                Role::Status,
                &toast.title,
                toast.description.clone(),
                LogicalRect::new(width - 360.0, height - 92.0, 340.0, 72.0),
                NodeState {
                    live: Some(if toast.warning {
                        Live::Assertive
                    } else {
                        Live::Polite
                    }),
                    ..NodeState::default()
                },
                &[],
                None,
            );
        }
        if let Some(action) = self.toast.as_ref().and_then(|toast| toast.action.as_ref()) {
            tree.add_button(
                root,
                "overlay.toast.action",
                &action.label,
                LogicalRect::new(width - 110.0, height - 76.0, 80.0, 24.0),
                "toast.action",
                NodeState::default(),
            );
        }
        tree.set_fallback_focus_control(self.accessibility_focus_control.as_deref());
        if let Some(focus) = recovery_focus {
            // The crash report is the last visual overlay and must override a
            // stale focus left on the workspace or another modal.
            tree.set_focus(focus);
        } else if self.settings_state.onboarding.open {
            tree.set_default_focus("overlay.onboarding.close");
        } else if self.release_notes_open {
            tree.set_default_focus("overlay.release-notes.close");
        } else if self.blocking_confirmation_open() {
            tree.set_default_focus("overlay.confirmation.cancel");
        } else if self.feedback_popover_open {
            tree.set_default_focus(if self.feedback_category.is_some() {
                "overlay.feedback.message"
            } else {
                "overlay.feedback.category.feedback"
            });
        } else if self.title_bar_more_open {
            tree.set_default_focus("overlay.title-bar-more.release-notes");
        } else if self.cli_status_menu_open {
            tree.set_default_focus("overlay.cli-status.refresh");
        }
        tree.finish()
    }

    pub(super) fn perform_accessibility_action(
        &mut self,
        event: crate::accessibility::AccessibilityAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use accesskit::Action;

        if self.perform_approval_accessibility_action(&event, window, cx) {
            return;
        }
        if self.perform_painted_accessibility_action(&event, window, cx) {
            return;
        }
        if event.action == Action::Focus {
            self.accessibility_focus_control = Some(event.control.clone());
            if let Some(index) = [
                "right-panel:file-tree",
                "right-panel:search",
                "right-panel:source-control",
                "right-panel:browser",
            ]
            .iter()
            .position(|control| *control == event.control)
            {
                self.right_panel_focused_index = index;
                self.right_panel_segment_focus.focus(window, cx);
            }
            if let Some(project) = event
                .control
                .strip_prefix("directory.toggle:")
                .and_then(|id| id.parse::<backend_protocol::ProjectId>().ok())
            {
                if let Some(focus) = self.directories.file_toggle_focus.borrow().get(&project) {
                    focus.focus(window, cx);
                }
            }
            if let Some(control) = event.control.strip_prefix("directory.map:") {
                let mut parts = control.splitn(3, ':');
                if let (Some(project), Some(_), Some(path)) =
                    (parts.next(), parts.next(), parts.next())
                {
                    if let Ok(project) = project.parse::<backend_protocol::ProjectId>() {
                        if let Some(focus) = self
                            .directories
                            .row_focus
                            .borrow()
                            .get(&(project, path.into()))
                        {
                            focus.focus(window, cx);
                        }
                    }
                }
            }
            cx.notify();
        }
        let click = event.action == Action::Click;
        if click && self.handle_resident_backend_control(&event.control, window, cx) {
            return;
        }
        match event.control.as_str() {
            "workspace.open-folder" if click => self.choose_workspace_folder(cx),
            "recovery.retry" if click && self.render_failure.is_some() => {
                self.render_failure = None;
                cx.notify();
            }
            "recovery.continue" if click && self.previous_panic_report.is_some() => {
                self.render_failure = None;
                self.previous_panic_report = None;
                cx.notify();
            }
            "recovery.home"
                if click
                    && (self.render_failure.is_some() || self.previous_panic_report.is_some()) =>
            {
                self.render_failure = None;
                self.previous_panic_report = None;
                self.show_project_overview(cx);
                self.session_ui.active_task = None;
                self.persist_workspace_ui();
                cx.notify();
            }
            "recovery.reload"
                if click
                    && (self.render_failure.is_some() || self.previous_panic_report.is_some()) =>
            {
                cx.restart();
            }
            "recovery.export-diagnostics"
                if click
                    && (self.render_failure.is_some() || self.previous_panic_report.is_some()) =>
            {
                self.export_runtime_diagnostic_bundle(cx);
            }
            "recovery.copy"
                if click
                    && (self.render_failure.is_some() || self.previous_panic_report.is_some()) =>
            {
                let details = self
                    .render_failure
                    .as_ref()
                    .map(|failure| failure.details.clone())
                    .or_else(|| self.previous_panic_report.clone())
                    .unwrap_or_default();
                cx.write_to_clipboard(ClipboardItem::new_string(details));
            }
            "toolbar.left-dock" if click => self.toggle_left_dock(cx),
            "toolbar.navigate-back" if click => self.navigate_back(cx),
            "toolbar.navigate-forward" if click => self.navigate_forward(cx),
            "toolbar.right-dock" if click => self.toggle_right_dock(cx),
            "toolbar.command-palette" if click => self.open_command_palette(window, cx),
            "toolbar.settings" if click => self.open_settings(cx),
            "toolbar.more" if click => self.toggle_title_bar_more(cx),
            "title-bar-more.release-notes" if click => {
                self.title_bar_more_open = false;
                self.release_notes_open = true;
                self.cli_status_menu_open = false;
                self.feedback_popover_open = false;
                cx.notify();
            }
            "title-bar-more.feedback" if click => {
                self.title_bar_more_open = false;
                self.toggle_feedback_popover(cx);
            }
            "toolbar.update" if click => match &self.updater.view {
                crate::updater::UpdateView::Available(_) => self.start_update_download(cx),
                crate::updater::UpdateView::Downloaded { .. } => self.start_update_install(cx),
                crate::updater::UpdateView::Error { .. } => self.start_update_check(true, cx),
                crate::updater::UpdateView::Hidden
                | crate::updater::UpdateView::Checking
                | crate::updater::UpdateView::Downloading { .. }
                | crate::updater::UpdateView::Installing { .. }
                | crate::updater::UpdateView::Disabled => {}
            },
            "toolbar.cli-status" if click => self.toggle_cli_status_menu(cx),
            "settings.modal.close" if click => self.close_settings(window, cx),
            "settings.language-menu" if click => self.toggle_settings_language_menu(cx),
            "toolbar.new-session" if click => self.open_new_session_tab(cx),
            control if click && control.starts_with("directory.toggle:") => {
                if let Ok(project) = control.trim_start_matches("directory.toggle:").parse() {
                    self.toggle_project_files(project, cx);
                }
            }
            control if click && control.starts_with("directory.map:") => {
                let mut parts = control.trim_start_matches("directory.map:").splitn(3, ':');
                if let (Some(project), Some(kind), Some(path)) =
                    (parts.next(), parts.next(), parts.next())
                {
                    if let Ok(project) = project.parse() {
                        self.activate_map_row(
                            project,
                            path.into(),
                            kind == "d",
                            gpui::Modifiers::default(),
                            cx,
                        );
                    }
                }
            }
            "right-panel:browser" if click => self.open_captures(cx),
            "right-panel:file-tree" if click => {
                self.select_right_panel(RightDockPanel::FileTree, window, cx)
            }
            "right-panel:search" if click => {
                self.select_right_panel(RightDockPanel::Search, window, cx)
            }
            "right-panel:source-control" if click => {
                self.select_right_panel(RightDockPanel::SourceControl, window, cx)
            }
            "file-search.input" => {
                if event.action == Action::SetValue {
                    if let Some(value) = event.value {
                        self.file_search_input
                            .update(cx, |input, cx| input.set_content(value, cx));
                    }
                }
                self.file_search_input
                    .read(cx)
                    .focus_handle()
                    .focus(window, cx);
                cx.notify();
            }
            "command-palette.input" => {
                if event.action == Action::SetValue {
                    if let Some(value) = event.value {
                        self.palette_input
                            .update(cx, |input, cx| input.set_content(value, cx));
                    }
                }
                self.palette_input.read(cx).focus_handle().focus(window, cx);
                cx.notify();
            }
            "feedback.input" => {
                if event.action == Action::SetValue {
                    if let Some(value) = event.value {
                        self.feedback_input
                            .update(cx, |input, cx| input.set_content(value, cx));
                    }
                }
                self.feedback_input
                    .read(cx)
                    .focus_handle()
                    .focus(window, cx);
                cx.notify();
            }
            "feedback.send" if click && !self.feedback_sending => self.submit_feedback(cx),
            "feedback.category:feedback" if click => {
                self.choose_feedback_category(FeedbackCategory::Feedback, window, cx)
            }
            "feedback.category:bug" if click => {
                self.choose_feedback_category(FeedbackCategory::Bug, window, cx)
            }
            "feedback.category:feature" if click => {
                self.choose_feedback_category(FeedbackCategory::Feature, window, cx)
            }
            "feedback.back" if click => {
                self.feedback_category = None;
                self.feedback_error = None;
                cx.notify();
            }
            "feedback.close" if click => {
                self.feedback_popover_open = false;
                self.feedback_category = None;
                self.feedback_error = None;
                cx.notify();
            }
            "feedback.diagnostics" if click && !self.feedback_sending => {
                self.feedback_include_diagnostics = !self.feedback_include_diagnostics;
                cx.notify();
            }
            "feedback.follow-x" if click => self.open_external_url("https://x.com/n_asuy", cx),
            "cli-status.refresh" if click => self.refresh_cli_status(cx),
            "cli-status.chro-releases" if click => {
                self.open_external_url(&server_contract::releases_url(), cx)
            }
            "cli-status.copy-chro-install" if click => self.copy_cli_install(cx),
            "agent-registration.install" if click => self.probe_cli_registration(Some(true), cx),
            "agent-registration.remove" if click => self.probe_cli_registration(Some(false), cx),
            "agent-skill.install" if click => self.probe_agent_skill(true, cx),
            control if click && control.starts_with("cli-status.agent-guide:") => {
                if let Some(executor) = control
                    .strip_prefix("cli-status.agent-guide:")
                    .and_then(backend_protocol::BaseCodingAgent::from_cli_name)
                {
                    self.open_external_url(crate::onboarding::install_guide_url(executor), cx);
                }
            }
            "backend.retry" if click => {
                self.lifecycle(ui_core::host::Lifecycle::RestartBackend, cx);
                self.hydration = HydrationState::LoadingMetadata;
                cx.notify();
            }
            "release-notes.close" if click => {
                self.release_notes_open = false;
                cx.notify();
            }
            "release-notes.check" if click => self.start_update_check(true, cx),
            "onboarding.close" | "onboarding.skip" if click => self.complete_onboarding(cx),
            "onboarding.get-started" if click => self.enter_onboarding_agent_step(cx),
            "onboarding.back" if click => self.onboarding_back(cx),
            "onboarding.capability:skill" if click => self.toggle_onboarding_capability(
                crate::onboarding::CapabilityAction::InstallSkill,
                cx,
            ),
            "onboarding.capability:command" if click => self.toggle_onboarding_capability(
                crate::onboarding::CapabilityAction::RegisterCommand,
                cx,
            ),
            "onboarding.continue" if click => self.onboarding_continue(cx),
            "onboarding.agent-retry" if click => {
                self.api.request_executor_install_status();
                cx.notify();
            }
            control if click && control.starts_with("onboarding.agent:") => {
                if let Some(executor) = control
                    .strip_prefix("onboarding.agent:")
                    .and_then(backend_protocol::BaseCodingAgent::from_cli_name)
                {
                    self.select_onboarding_agent(executor, cx);
                }
            }
            control if click && control.starts_with("onboarding.agent-guide:") => {
                if let Some(executor) = control
                    .strip_prefix("onboarding.agent-guide:")
                    .and_then(backend_protocol::BaseCodingAgent::from_cli_name)
                {
                    self.open_external_url(crate::onboarding::install_guide_url(executor), cx);
                }
            }
            "onboarding.theme:system" if click => {
                self.set_theme(ui_core::ThemeMode::System, window, cx)
            }
            "onboarding.theme:light" if click => {
                self.set_theme(ui_core::ThemeMode::Light, window, cx)
            }
            "onboarding.theme:dark" if click => {
                self.set_theme(ui_core::ThemeMode::Dark, window, cx)
            }
            "onboarding.open-workspace" if click => self.choose_onboarding_workspace_folder(cx),
            "overlay.dismiss" if click => self.close_command_palette(window, cx),
            "confirmation.cancel" if click => self.dismiss_blocking_confirmation(cx),
            control if click && control.starts_with("pane.maximize:") => {
                if let Some(pane) = control.strip_prefix("pane.maximize:").and_then(|id| {
                    self.workspace
                        .layout
                        .leaves()
                        .into_iter()
                        .find(|leaf| leaf.id.to_string() == id)
                        .map(|leaf| leaf.id)
                }) {
                    self.focus_pane(pane, cx);
                    self.toggle_pane_maximized(cx);
                    cx.notify();
                }
            }
            "settings.archived-limit" => {
                if let Some(input) = self.polish_state.limit_input.clone() {
                    if event.action == Action::SetValue {
                        if let Some(value) = event.value {
                            input.update(cx, |input, cx| input.set_content(value, cx));
                        }
                    }
                    input.read(cx).focus_handle().focus(window, cx);
                    cx.notify();
                }
            }
            "execution.search" => {
                if let Some(menu) = self.execution_menu {
                    if event.action == Action::SetValue {
                        if let Some(value) = event.value {
                            if let Some(state) = self.execution_options.get_mut(&menu.tab_id) {
                                state.branch_query = value.clone();
                            }
                            if let Some(menu) = &mut self.execution_menu {
                                menu.active_index = 0;
                            }
                            if let Some(input) = self.branch_search_inputs.get(&menu.tab_id) {
                                input.update(cx, |input, cx| input.set_content(value, cx));
                            }
                        }
                    }
                    if let Some(input) = self.branch_search_inputs.get(&menu.tab_id) {
                        input.read(cx).focus_handle().focus(window, cx);
                    }
                    cx.notify();
                }
            }
            control if click && control.starts_with("execution.choice:") => {
                if let Some(index) = control
                    .strip_prefix("execution.choice:")
                    .and_then(|value| value.parse::<usize>().ok())
                {
                    if let Some(menu) = &mut self.execution_menu {
                        menu.active_index = index;
                    }
                    if let Some(menu) = self.execution_menu {
                        self.select_active_execution_item(menu, window, cx);
                    }
                }
            }
            "toast.action" if click => {
                if let Some(action) = self.toast.as_ref().and_then(|toast| toast.action.clone()) {
                    self.activate_toast_action(action, cx);
                }
            }
            "confirmation.confirm" if click => self.activate_blocking_confirmation(cx),
            "overview.project-switcher" if click => {
                self.toggle_overview_project_switcher(window, cx)
            }
            "overview.project-search" => {
                if event.action == Action::SetValue {
                    if let Some(value) = event.value {
                        self.overview_project_search_input
                            .update(cx, |input, cx| input.set_content(value, cx));
                    }
                }
                self.overview_project_search_input
                    .read(cx)
                    .focus_handle()
                    .focus(window, cx);
                cx.notify();
            }
            "overview.new-session" if click => self.open_new_session_tab(cx),
            "overview.search-files" if click => {
                self.select_right_panel(RightDockPanel::Search, window, cx)
            }
            "overview.skills" if click => self.open_skills(cx),
            "overview.gallery" if click => self.open_gallery(cx),
            control if control.starts_with("overview.project:") && click => {
                let target = control.trim_start_matches("overview.project:");
                if let Some(project_id) = self
                    .sessions
                    .read(cx)
                    .backend_projects()
                    .iter()
                    .find(|project| project.id.to_string() == target)
                    .map(|project| project.id)
                {
                    self.overview_project_switcher_open = false;
                    self.open_project(project_id, cx);
                }
            }
            "settings.language:en" if click => {
                self.set_preferences_language(backend_protocol::LanguagePreference::En, cx)
            }
            "settings.language:ja" if click => {
                self.set_preferences_language(backend_protocol::LanguagePreference::Ja, cx)
            }
            "settings.theme:system" if click => {
                self.set_theme(ui_core::ThemeMode::System, window, cx)
            }
            "settings.theme:light" if click => {
                self.set_theme(ui_core::ThemeMode::Light, window, cx)
            }
            "settings.theme:dark" if click => self.set_theme(ui_core::ThemeMode::Dark, window, cx),
            "settings.theme-menu" if click => {
                self.toggle_settings_menu(crate::settings_view::SettingsMenu::Theme, cx)
            }
            "settings.preference:hidden-entries" if click => self.toggle_show_hidden_entries(cx),
            "settings.preference:nest-delegations" if click => self.toggle_nest_delegations(cx),
            "settings.editor.font-size:decrease" if click => self.step_editor_font_size(-1, cx),
            "settings.editor.font-size:increase" if click => self.step_editor_font_size(1, cx),
            "settings.editor.line-height:decrease" if click => self.step_editor_line_height(-1, cx),
            "settings.editor.line-height:increase" if click => self.step_editor_line_height(1, cx),
            "settings.editor.font-size:menu" if click => {
                self.toggle_settings_menu(crate::settings_view::SettingsMenu::EditorFontSize, cx)
            }
            "settings.editor.line-height:menu" if click => {
                self.toggle_settings_menu(crate::settings_view::SettingsMenu::EditorLineHeight, cx)
            }
            control if control.starts_with("settings.editor.font-size:") && click => {
                if let Ok(font_size) = control
                    .trim_start_matches("settings.editor.font-size:")
                    .parse()
                {
                    self.set_editor_font_size(font_size, cx);
                }
            }
            control if control.starts_with("settings.editor.line-height:") && click => {
                if let Ok(line_height) = control
                    .trim_start_matches("settings.editor.line-height:")
                    .parse()
                {
                    self.set_editor_line_height(line_height, cx);
                }
            }
            control if control.starts_with("settings.mobile.") => {
                self.dispatch_mobile_accessibility(&event, window, cx);
            }
            "settings.mcp.target-menu" if click => {
                self.toggle_settings_menu(crate::settings_view::SettingsMenu::McpTarget, cx)
            }
            "settings.notification:enabled" if click => self.toggle_notifications_enabled(cx),
            "settings.notification:task-complete" if click => {
                self.toggle_notifications_on_task_complete(cx)
            }
            "settings.notification:input-needed" if click => {
                self.toggle_notifications_on_input_needed(cx)
            }
            "settings.merge.reload" if click => self.ensure_merge_settings_loaded(true, cx),
            "settings.merge.reset" if click => self.reset_merge_settings(cx),
            "settings.merge.save" if click => self.save_merge_settings(cx),
            "settings.merge.template" => {
                if event.action == Action::SetValue {
                    if let Some(value) = event.value {
                        self.settings_state
                            .merge_commit_template_input
                            .update(cx, |input, cx| input.set_content(value, cx));
                    }
                }
                self.settings_state
                    .merge_commit_template_input
                    .read(cx)
                    .focus_handle()
                    .focus(window, cx);
                cx.notify();
            }
            control if click && control.starts_with("settings.mcp.target:") => {
                if let Some(executor) = control
                    .strip_prefix("settings.mcp.target:")
                    .and_then(BaseCodingAgent::from_cli_name)
                {
                    self.select_mcp_target(executor, cx);
                }
            }
            "settings.mcp.check" if click => self.check_mcp_status(cx),
            "settings.mcp.reload" if click => self.ensure_mcp_loaded(true, cx),
            "settings.mcp.save" if click => self.save_mcp_config(cx),
            "settings.mcp.editor" => {
                if event.action == Action::SetValue {
                    if let Some(value) = event.value {
                        self.settings_state
                            .mcp_editor
                            .update(cx, |input, cx| input.set_content(value, cx));
                    }
                }
                self.settings_state
                    .mcp_editor
                    .read(cx)
                    .focus_handle()
                    .focus(window, cx);
                cx.notify();
            }
            control if control.starts_with("settings.launch:") => {
                self.handle_launch_accessibility(control, event.action, event.value, window, cx);
            }
            control if click && control.starts_with("settings.default.") => {
                self.handle_default_profile_accessibility(control, cx);
            }
            "settings.agent.refresh"
                if click && !self.agents.read(cx).cli_status().is_loading() =>
            {
                self.api.request_cli_status();
                self.api.request_agent_models_refresh();
                self.ensure_launch_settings_loaded(true);
            }
            "settings.pi.reload" if click => self.ensure_pi_credentials_loaded(true, cx),
            "settings.pi.provider-menu" if click => {
                self.settings_state.pi_credentials_panel.provider_menu_open =
                    !self.settings_state.pi_credentials_panel.provider_menu_open;
                cx.notify();
            }
            "settings.pi.custom-provider" => {
                if event.action == Action::SetValue {
                    if let Some(value) = event.value {
                        self.settings_state
                            .pi_custom_provider_input
                            .update(cx, |input, cx| input.set_content(value, cx));
                    }
                }
                self.settings_state
                    .pi_custom_provider_input
                    .read(cx)
                    .focus_handle()
                    .focus(window, cx);
                cx.notify();
            }
            "settings.pi.api-key" => {
                if event.action == Action::SetValue {
                    if let Some(value) = event.value {
                        self.settings_state
                            .pi_api_key_input
                            .update(cx, |input, cx| input.set_content(value, cx));
                    }
                }
                self.settings_state
                    .pi_api_key_input
                    .read(cx)
                    .focus_handle()
                    .focus(window, cx);
                cx.notify();
            }
            "settings.pi.save" if click => self.save_pi_api_key(cx),
            "settings.flags.reload" if click => self.ensure_feature_flags_loaded(true, cx),
            "settings.flags.reset" if click => self.clear_feature_flag_overrides(cx),
            "settings.onboarding.reopen" if click => self.reopen_onboarding(false, cx),
            "settings.onboarding.reset" if click => self.reopen_onboarding(true, cx),
            "settings.worktrees.reload" if click => {
                self.ensure_worktree_diagnostics_loaded(true, cx)
            }

            "settings.worktrees.select-all" if click => self.select_all_worktree_cleanup_paths(cx),
            "settings.worktrees.finished-only" if click => self.toggle_worktree_finished_only(cx),
            "settings.worktrees.clean-selected" if click => {
                let paths = self
                    .settings_state
                    .worktree_diagnostics_panel
                    .selected_visible_paths();
                self.confirm_worktree_cleanup(paths, cx);
            }
            "settings.worktrees.clean-all" if click => {
                self.cleanup_worktrees(Vec::new(), cx);
            }
            "settings.diagnostics:copy" if click => {
                cx.write_to_clipboard(ClipboardItem::new_string(
                    self.privacy_safe_diagnostic_export(cx),
                ));
                self.show_toast(self.text(T::RuntimeCopySuccess).into(), false, cx);
            }
            "settings.diagnostics:export" if click => self.export_runtime_diagnostic_bundle(cx),
            "settings.diagnostics:logs" if click => {
                self.lifecycle(ui_core::host::Lifecycle::RevealLogs, cx)
            }
            control if control.starts_with("settings.pi.provider:") && click => {
                let provider = control
                    .trim_start_matches("settings.pi.provider:")
                    .to_owned();
                self.settings_state.pi_credentials_panel.provider_menu_open = false;
                self.select_pi_credential_provider(provider, cx);
            }
            control if control.starts_with("settings.pi.delete:") && click => {
                self.delete_pi_credential(
                    control.trim_start_matches("settings.pi.delete:").to_owned(),
                    cx,
                );
            }
            control if control.starts_with("settings.flag.select:") && click => {
                let key = control.trim_start_matches("settings.flag.select:");
                self.settings_state.feature_flags_panel.open_override_menu = if self
                    .settings_state
                    .feature_flags_panel
                    .open_override_menu
                    .as_deref()
                    == Some(key)
                {
                    None
                } else {
                    Some(key.to_owned())
                };
                cx.notify();
            }
            control if control.starts_with("settings.flag.value:") && click => {
                let value = control.trim_start_matches("settings.flag.value:");
                if let Some((key, option)) = value.rsplit_once(':') {
                    let value = match option {
                        "on" => Some(true),
                        "off" => Some(false),
                        "default" => None,
                        _ => return,
                    };
                    self.set_feature_flag_override(key.to_owned(), value, cx);
                }
            }
            control if control.starts_with("settings.worktree.toggle:") && click => {
                self.toggle_worktree_cleanup_path(
                    control
                        .trim_start_matches("settings.worktree.toggle:")
                        .to_owned(),
                    cx,
                );
            }
            control if control.starts_with("settings.worktrees.project:") && click => {
                let project = control.trim_start_matches("settings.worktrees.project:");
                self.set_worktree_project_filter(
                    (!project.is_empty()).then(|| project.to_owned()),
                    cx,
                );
            }
            control if control.starts_with("settings.worktree.delete:") && click => {
                self.confirm_worktree_cleanup(
                    vec![control
                        .trim_start_matches("settings.worktree.delete:")
                        .to_owned()],
                    cx,
                );
            }
            control if control.starts_with("settings.section:") && click => {
                let Some(section) = crate::settings_view::SettingsSection::from_control(
                    control.trim_start_matches("settings.section:"),
                ) else {
                    return;
                };
                self.set_settings_section(section, cx);
            }
            "settings.remote-host:add" if click => {
                self.open_remote_host_dialog(None, window, cx);
            }
            control if control.starts_with("settings.remote-host-edit:") && click => {
                let target = control.trim_start_matches("settings.remote-host-edit:");
                if let Some(host) = self
                    .remote_hosts
                    .registry
                    .hosts()
                    .iter()
                    .find(|details| details.host.id.to_string() == target)
                    .cloned()
                {
                    self.open_remote_host_dialog(Some(&host), window, cx);
                }
            }
            control if control.starts_with("settings.remote-host-enabled:") && click => {
                let target = control.trim_start_matches("settings.remote-host-enabled:");
                if let Some(host) = self
                    .remote_hosts
                    .registry
                    .hosts()
                    .iter()
                    .find(|details| details.host.id.to_string() == target)
                    .map(|details| details.host.clone())
                {
                    self.set_remote_host_enabled(host.id, !host.enabled, cx);
                }
            }
            control if control.starts_with("tab.activate:") && click => {
                let target = control.trim_start_matches("tab.activate:");
                let destination = self.workspace.layout.leaves().into_iter().find_map(|leaf| {
                    leaf.tabs
                        .iter()
                        .find(|tab| tab.id.to_string() == target)
                        .map(|tab| (leaf.id, tab.id))
                });
                if let Some((pane_id, tab_id)) = destination {
                    self.activate_tab(pane_id, tab_id, cx);
                }
            }
            control if control.starts_with("tab.close:") && click => {
                let target = control.trim_start_matches("tab.close:");
                if let Some(tab_id) = self
                    .workspace
                    .layout
                    .tabs()
                    .into_iter()
                    .find(|tab| tab.id.to_string() == target)
                    .map(|tab| tab.id)
                {
                    self.close_tab(tab_id, cx);
                }
            }
            control if control.starts_with("project.open:") && click => {
                let target = control.trim_start_matches("project.open:");
                if let Some(project_id) = self
                    .sessions
                    .read(cx)
                    .backend_projects()
                    .iter()
                    .find(|project| project.id.to_string() == target)
                    .map(|project| project.id)
                {
                    self.open_project(project_id, cx);
                }
            }
            control if control.starts_with("session.open:") && click => {
                let target = control.trim_start_matches("session.open:");
                if let Some((task_id, title)) = self
                    .sessions
                    .read(cx)
                    .backend_tasks()
                    .iter()
                    .find(|task| task.id.to_string() == target)
                    .map(|task| (task.id, task.title.clone()))
                {
                    self.open_session(task_id, title, cx);
                }
            }
            "dictation.cancel" if click => self.cancel_dictation(cx),
            "dictation.finish" if click => self.finish_dictation(false, cx),
            "dictation.model" if click => self.voice_model_action(cx),
            control if control.starts_with("dictation.language:") && click => {
                self.set_dictation_language(control.trim_start_matches("dictation.language:"), cx);
            }
            control if control.starts_with("dictation.start:") && click => {
                if let Ok(id) = control
                    .trim_start_matches("dictation.start:")
                    .parse::<Uuid>()
                {
                    self.toggle_dictation(TabId(id), cx);
                }
            }
            control if control.starts_with("composer-git-init:") && click => {
                if let Some(tab_id) = control
                    .strip_prefix("composer-git-init:")
                    .and_then(|id| id.parse::<Uuid>().ok().map(TabId))
                {
                    self.initialize_composer_repository(tab_id, cx);
                }
            }
            control if control.starts_with("conflict.") && click => {
                let Some((action, target)) = control
                    .strip_prefix("conflict.")
                    .and_then(|rest| rest.split_once(':'))
                else {
                    return;
                };
                let (tab, file_index) = target
                    .split_once(':')
                    .map_or((target, None), |(tab, index)| {
                        (tab, index.parse::<usize>().ok())
                    });
                let Some(tab_id) = tab.parse::<Uuid>().ok().map(TabId) else {
                    return;
                };
                match action {
                    "resolve" => self.resolve_session_conflicts(tab_id, cx),
                    "files" => self.toggle_conflict_files(tab_id, cx),
                    "more" => self.toggle_conflict_menu(tab_id, cx),
                    "open-editor" => self.open_conflict_editor(tab_id, cx),
                    "show-diff" => self.show_conflicts_in_diff(tab_id, None, cx),
                    "abort" => self.abort_session_conflicts(tab_id, cx),
                    "file" => {
                        let path = file_index.and_then(|index| {
                            self.conflict_tray_view(tab_id, cx)
                                .and_then(|view| view.files.get(index).cloned())
                        });
                        if path.is_some() {
                            self.show_conflicts_in_diff(tab_id, path, cx);
                        }
                    }
                    _ => {}
                }
            }
            control if control.starts_with("composer.tools:") && click => {
                let target = control.trim_start_matches("composer.tools:");
                if let Some(tab_id) = self
                    .composers
                    .keys()
                    .find(|tab_id| tab_id.to_string() == target)
                    .copied()
                {
                    self.composer_popovers.remove(&tab_id);
                    self.runtime_menu = None;
                    self.execution_menu = None;
                    self.references_popover = None;
                    self.composer_tools_menu =
                        (self.composer_tools_menu != Some(tab_id)).then_some(tab_id);
                    cx.notify();
                }
            }
            control if control.starts_with("composer.runtime:") && click => {
                let target = control.trim_start_matches("composer.runtime:");
                if let Some(tab_id) = self
                    .composers
                    .keys()
                    .find(|tab_id| tab_id.to_string() == target)
                    .copied()
                {
                    self.toggle_runtime_menu(tab_id, cx);
                }
            }
            control if control.starts_with("composer.execution-branch:") && click => {
                let target = control.trim_start_matches("composer.execution-branch:");
                if let Some(tab_id) = self
                    .composers
                    .keys()
                    .find(|tab_id| tab_id.to_string() == target)
                    .copied()
                {
                    self.open_execution_menu(tab_id, ExecutionMenuView::Branch, window, cx);
                }
            }
            control if control.starts_with("composer.execution-location:") && click => {
                let target = control.trim_start_matches("composer.execution-location:");
                if let Some(tab_id) = self
                    .composers
                    .keys()
                    .find(|tab_id| tab_id.to_string() == target)
                    .copied()
                {
                    self.open_execution_menu(tab_id, ExecutionMenuView::Location, window, cx);
                }
            }
            control if control.starts_with("composer.execution-project:") && click => {
                let target = control.trim_start_matches("composer.execution-project:");
                if let Some(tab_id) = self
                    .composers
                    .keys()
                    .find(|tab_id| tab_id.to_string() == target)
                    .copied()
                {
                    self.open_execution_menu(tab_id, ExecutionMenuView::Project, window, cx);
                }
            }
            control if control.starts_with("composer.execution-mode:") && click => {
                let target = control.trim_start_matches("composer.execution-mode:");
                if let Some(tab_id) = self
                    .composers
                    .keys()
                    .find(|tab_id| tab_id.to_string() == target)
                    .copied()
                {
                    self.open_execution_menu(tab_id, ExecutionMenuView::Mode, window, cx);
                }
            }
            control if control.starts_with("composer.input:") => {
                let target = control.trim_start_matches("composer.input:");
                if let Some((tab_id, input)) = self
                    .composers
                    .iter()
                    .find(|(tab_id, _)| tab_id.to_string() == target)
                    .map(|(tab_id, input)| (*tab_id, input.clone()))
                {
                    if event.action == Action::SetValue {
                        if let Some(value) = event.value {
                            input.update(cx, |input, cx| input.set_content(value, cx));
                        }
                    }
                    input.read(cx).focus_handle().focus(window, cx);
                    self.force_conversation_to_bottom(tab_id, cx);
                    cx.notify();
                }
            }
            control if control.starts_with("composer.submit:") && click => {
                let target = control.trim_start_matches("composer.submit:");
                if let Some((tab_id, input)) = self
                    .composers
                    .iter()
                    .find(|(tab_id, _)| tab_id.to_string() == target)
                    .map(|(tab_id, input)| (*tab_id, input.clone()))
                {
                    let value = input.read(cx).content().to_owned();
                    self.submit_tab_composer(tab_id, value, cx);
                }
            }
            control if control.starts_with("composer.stop:") && click => {
                let target = control.trim_start_matches("composer.stop:");
                if let Some(tab_id) = self
                    .composers
                    .keys()
                    .find(|tab_id| tab_id.to_string() == target)
                    .copied()
                {
                    self.cancel_tab_prompt(tab_id, cx);
                }
            }
            _ => {}
        }
    }
}

/// Screen-reader role for a transcript row. The accessibility log reads the
/// same projected entries the conversation renders, so an in-flight prompt is
/// announced exactly like the message the backend echoes back.
pub(super) fn conversation_entry_role_label(
    entry: &backend_protocol::DisplayEntry,
    locale: Locale,
) -> &'static str {
    use backend_protocol::NormalizedEntryType;

    match (
        entry.normalized().map(|normalized| &normalized.entry_type),
        locale,
    ) {
        (Some(NormalizedEntryType::UserMessage), Locale::En) => "Message from you",
        (Some(NormalizedEntryType::UserMessage), Locale::Ja) => "あなたのメッセージ",
        (Some(NormalizedEntryType::AssistantMessage), Locale::En) => "Assistant response",
        (Some(NormalizedEntryType::AssistantMessage), Locale::Ja) => "アシスタントの返信",
        (_, Locale::En) => "System message",
        (_, Locale::Ja) => "システムメッセージ",
    }
}

fn hash_accessibility_bounds(bounds: Bounds<Pixels>, key: &mut impl std::hash::Hasher) {
    for value in [
        bounds.origin.x,
        bounds.origin.y,
        bounds.size.width,
        bounds.size.height,
    ] {
        f32::from(value).to_bits().hash(key);
    }
}
fn hash_accessibility_list_geometry(state: &ListState, key: &mut impl std::hash::Hasher) {
    let top = state.logical_scroll_top();
    top.item_ix.hash(key);
    f32::from(top.offset_in_item).to_bits().hash(key);
    hash_accessibility_bounds(state.viewport_bounds(), key);
}
#[cfg(test)]
mod publication_geometry_tests {
    use super::*;
    use std::hash::Hasher;
    #[test]
    fn actual_scroll_and_measured_composer_growth_publish_without_native_resize() {
        let viewport = gpui::size(px(800.), px(600.));
        let list = ListState::new(4, ListAlignment::Top, px(0.));
        let mut work = regions::RootWork::default();
        let geometry = |height: f32| {
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            hash_accessibility_list_geometry(&list, &mut hash);
            hash_accessibility_bounds(
                Bounds::new(
                    gpui::point(px(10.), px(400.)),
                    gpui::size(px(600.), px(height)),
                ),
                &mut hash,
            );
            hash.finish()
        };
        assert!(work.accessibility_due(None, viewport, 2., geometry(40.)));
        assert!(
            !work.accessibility_due(None, viewport, 2., geometry(40.)),
            "pure hover does not change native projection inputs"
        );
        list.scroll_to(ListOffset {
            item_ix: 1,
            offset_in_item: px(5.),
        });
        assert!(
            work.accessibility_due(None, viewport, 2., geometry(40.)),
            "real list scroll must publish even at the same native viewport"
        );
        assert!(!work.accessibility_due(None, viewport, 2., geometry(40.)));
        assert!(
            work.accessibility_due(None, viewport, 2., geometry(140.)),
            "completed intrinsic composer geometry must publish in the same foreground turn"
        );
    }
}

#[cfg(test)]
mod laid_out_geometry_tests {
    use std::rc::Rc;

    use super::super::test_host::{open_fixture_project, open_window};
    use super::*;

    /// The published bounds of the node labelled `label`, in logical px.
    fn published(
        snapshot: &crate::accessibility::AccessibilitySnapshot,
        scale: f64,
        label: &str,
    ) -> Option<LogicalRectTuple> {
        snapshot
            .update()
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .and_then(|(_, node)| node.bounds())
            .map(|b| {
                (
                    b.x0 / scale,
                    b.y0 / scale,
                    b.width() / scale,
                    b.height() / scale,
                )
            })
    }

    type LogicalRectTuple = (f64, f64, f64, f64);

    fn tuple(bounds: Bounds<Pixels>) -> LogicalRectTuple {
        (
            f64::from(f32::from(bounds.origin.x)),
            f64::from(f32::from(bounds.origin.y)),
            f64::from(f32::from(bounds.size.width)),
            f64::from(f32::from(bounds.size.height)),
        )
    }

    #[gpui::test]
    fn containers_and_the_composer_are_published_where_they_are_laid_out(
        cx: &mut gpui::TestAppContext,
    ) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);
        cx.update(|window, cx| {
            let shell = shell.read(cx);
            let scale = f64::from(window.scale_factor());
            let snapshot = shell.accessibility_snapshot(window, cx);
            let region = |region: regions::Region| {
                tuple(
                    shell.region_views.borrow()[&region]
                        .read(cx)
                        .bounds
                        .get()
                        .expect("the region is laid out"),
                )
            };
            assert_eq!(
                published(&snapshot, scale, "Workspace controls"),
                Some(region(regions::Region::TopBar))
            );
            assert_eq!(
                published(&snapshot, scale, shell.text(T::Projects)),
                Some(region(regions::Region::Sidebar))
            );
            let tab = shell.active_surface_tab().expect("the Home tab").id;
            let composer = published(&snapshot, scale, shell.text(T::InputPlaceholder))
                .expect("the composer is published");
            let (cx0, cy0, cw, ch) = region(regions::Region::Composer(tab));
            assert!(
                composer.0 >= cx0
                    && composer.1 >= cy0
                    && composer.0 + composer.2 <= cx0 + cw
                    && composer.1 + composer.3 <= cy0 + ch,
                "the text field lies in the composer it is laid out in: {composer:?} in {:?}",
                (cx0, cy0, cw, ch)
            );
            let laid_out = shell.painted_accessibility.laid_out_bounds();
            let field = laid_out[&format!("composer.input:{tab}")];
            assert_eq!(
                composer,
                (field.x, field.y, field.width, field.height),
                "the field's node takes its laid-out bounds"
            );
            // Toolbar buttons, the project's sidebar row and the Home tab sit
            // where they are laid out.
            for (label, control) in [
                (
                    shell.text(T::OpenSettingsAria).to_owned(),
                    "toolbar.settings".to_owned(),
                ),
                (
                    shell.text(T::NavigateBack).to_owned(),
                    "toolbar.navigate-back".to_owned(),
                ),
                (
                    shell.text(T::ToggleSessionListAria).to_owned(),
                    "toolbar.left-dock".to_owned(),
                ),
            ] {
                let rect = laid_out
                    .get(&control)
                    .unwrap_or_else(|| panic!("{control} is laid out: {laid_out:?}"));
                assert_eq!(
                    published(&snapshot, scale, &label),
                    Some((rect.x, rect.y, rect.width, rect.height)),
                    "{label} takes the bounds {control} is laid out at"
                );
            }
            assert!(
                laid_out.contains_key(&format!("tab.activate:{tab}")),
                "the Home tab is laid out: {laid_out:?}"
            );
            // The sidebar publishes the rows it renders, inside itself.
            let sidebar = region(regions::Region::Sidebar);
            let rows = shell
                .painted_accessibility
                .in_scope(super::super::sidebar::SIDEBAR_ACCESSIBILITY_SCOPE);
            assert!(!rows.is_empty(), "the sidebar renders rows");
            for (key, _, rect) in rows {
                assert!(
                    rect.x >= sidebar.0
                        && rect.y >= sidebar.1
                        && rect.x + rect.width <= sidebar.0 + sidebar.2 + 0.5
                        && rect.height > 0.0,
                    "{key} lies in the sidebar {sidebar:?}: {rect:?}"
                );
            }
        });

        // A dialog's panel is published where it is laid out.
        cx.update(|_, cx| shell.update(cx, |shell, cx| shell.open_settings(cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let shell = shell.read(cx);
            let scale = f64::from(window.scale_factor());
            let snapshot = shell.accessibility_snapshot(window, cx);
            let panel = shell.painted_accessibility.laid_out_bounds()["overlay.settings"];
            assert_eq!(
                published(&snapshot, scale, shell.text(T::SettingsTitle)),
                Some((panel.x, panel.y, panel.width, panel.height))
            );
        });
    }

    /// Each name's published bounds (by node key, else by control) are the
    /// bounds it was laid out at.
    fn assert_laid_out(
        shell: &Entity<ChroShell>,
        cx: &mut gpui::VisualTestContext,
        names: &[String],
    ) {
        cx.update(|window, cx| {
            let shell = shell.read(cx);
            let scale = f64::from(window.scale_factor());
            let snapshot = shell.accessibility_snapshot(window, cx);
            let laid_out = shell.painted_accessibility.laid_out_bounds();
            for name in names {
                let rect = laid_out
                    .get(name)
                    .unwrap_or_else(|| panic!("{name} is laid out"));
                let published = snapshot
                    .bounds_of_key(name)
                    .or_else(|| snapshot.bounds_of_control(name))
                    .unwrap_or_else(|| panic!("{name} is published"));
                assert_eq!(
                    (
                        published.x0 / scale,
                        published.y0 / scale,
                        published.width() / scale,
                        published.height() / scale
                    ),
                    (rect.x, rect.y, rect.width, rect.height),
                    "{name} is published where it is laid out"
                );
            }
        });
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[gpui::test]
    fn onboarding_landing_and_folder_dialog_are_published_where_they_are_laid_out(
        cx: &mut gpui::TestAppContext,
    ) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        // A first run opens on onboarding once the window has hydrated.
        for _ in 0..10 {
            let tick = std::time::Duration::from_millis(50);
            clock.advance(tick);
            cx.executor().advance_clock(tick);
            cx.run_until_parked();
        }
        assert_laid_out(
            &shell,
            cx,
            &names(&[
                "overlay.onboarding",
                "onboarding.get-started",
                "onboarding.close",
            ]),
        );
        // Past onboarding with no project, the window lands on Open folder.
        cx.update(|_, cx| shell.update(cx, |shell, cx| shell.complete_onboarding(cx)));
        cx.run_until_parked();
        assert_laid_out(
            &shell,
            cx,
            &names(&["workspace.landing", "workspace.open-folder"]),
        );
        // Open folder asks the platform folder dialog for a single folder;
        // cancelling it leaves the landing in place.
        cx.update(|_, cx| shell.update(cx, |shell, cx| shell.choose_workspace_folder(cx)));
        cx.run_until_parked();
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|options| {
            assert!(options.directories && !options.files && !options.multiple);
            None
        });
        cx.run_until_parked();
        assert!(!cx.did_prompt_for_paths());
        assert!(cx.update(|_, cx| !shell.read(cx).workspace_folder_prompt_open));
        assert_laid_out(
            &shell,
            cx,
            &names(&["workspace.landing", "workspace.open-folder"]),
        );
    }

    #[gpui::test]
    fn settings_home_composer_and_agent_status_are_published_where_they_are_laid_out(
        cx: &mut gpui::TestAppContext,
    ) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);
        let tab = cx.update(|_, cx| {
            shell
                .read(cx)
                .active_surface_tab()
                .expect("an active tab")
                .id
        });
        // Home and its composer.
        assert_laid_out(
            &shell,
            cx,
            &[
                names(&[
                    "overview.new-session",
                    "overview.search-files",
                    "overview.skills",
                    "overview.gallery",
                    "overview.project-switcher",
                ]),
                vec![format!("composer.tools:{tab}")],
            ]
            .concat(),
        );
        // The agent status menu.
        cx.update(|_, cx| shell.update(cx, |shell, cx| shell.toggle_cli_status_menu(cx)));
        cx.run_until_parked();
        assert_laid_out(
            &shell,
            cx,
            &names(&["overlay.cli-status", "cli-status.refresh"]),
        );
        cx.update(|_, cx| shell.update(cx, |shell, cx| shell.toggle_cli_status_menu(cx)));
        cx.run_until_parked();
        // Settings: the section list, then controls of several sections.
        cx.update(|_, cx| shell.update(cx, |shell, cx| shell.open_settings(cx)));
        cx.run_until_parked();
        assert_laid_out(
            &shell,
            cx,
            &names(&[
                "settings.section:general",
                "settings.section:notifications",
                "settings.language-menu",
            ]),
        );
        for (section, controls) in [
            (
                crate::settings_view::SettingsSection::Notifications,
                names(&[
                    "settings.notification:enabled",
                    "settings.notification:task-complete",
                    "settings.notification:input-needed",
                ]),
            ),
            (
                crate::settings_view::SettingsSection::Workspace,
                names(&["settings.preference:hidden-entries"]),
            ),
            (
                crate::settings_view::SettingsSection::Editor,
                names(&[
                    "settings.editor.font-size:menu",
                    "settings.editor.line-height:menu",
                ]),
            ),
            (
                crate::settings_view::SettingsSection::Appearance,
                names(&["settings.theme-menu"]),
            ),
        ] {
            cx.update(|_, cx| {
                shell.update(cx, |shell, cx| shell.set_settings_section(section, cx))
            });
            cx.run_until_parked();
            assert_laid_out(&shell, cx, &controls);
        }
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.toggle_settings_menu(crate::settings_view::SettingsMenu::Theme, cx)
            })
        });
        cx.run_until_parked();
        assert_laid_out(
            &shell,
            cx,
            &names(&[
                "overlay.settings.content.theme.menu",
                "settings.theme:light",
                "settings.theme:dark",
            ]),
        );
    }

    #[gpui::test]
    fn settings_agents_lists_antigravity_and_configures_default_model_and_effort(
        cx: &mut gpui::TestAppContext,
    ) {
        let pump_feed = |clock: &crate::shell::host::ManualClock,
                         cx: &mut gpui::VisualTestContext| {
            for _ in 0..4 {
                let tick = std::time::Duration::from_millis(50);
                clock.advance(tick);
                cx.executor().advance_clock(tick);
                cx.run_until_parked();
            }
        };
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);

        let initial_envelope: backend_protocol::ExecutorProfileEnvelope =
            serde_json::from_value(serde_json::json!({
                "profile": {"executor": "CODEX", "variant": null},
                "profiles": {
                    "executors": {
                        "CLAUDE_CODE": {"DEFAULT": {"CLAUDE_CODE": {}}},
                        "CODEX": {"DEFAULT": {"CODEX": {}}},
                        "PI": {"DEFAULT": {"PI": {}}},
                        "GEMINI": {"DEFAULT": {"GEMINI": {}}},
                        "GROK": {"DEFAULT": {"GROK": {}}},
                        "ANTIGRAVITY": {"ANTIGRAVITY": {"ANTIGRAVITY": {}}},
                        "HERMES": {"HERMES": {"HERMES": {}}}
                    }
                }
            }))
            .unwrap();
        let mut agent_models = server_contract::model_catalog::bundled_models();
        agent_models.push(server_contract::model_catalog::AgentModelOption::plain(
            BaseCodingAgent::Antigravity,
            "gemini-4-carbon-high".into(),
            "Gemini 4 Carbon (High)".into(),
        ));

        cx.update(|_, cx| {
            let api = shell.read(cx).api.clone();
            api.publish_executor_catalog(crate::services::ExecutorCatalogState::Ready {
                envelope: initial_envelope.clone(),
                pi_models: Vec::new(),
                agent_models: agent_models.clone(),
            });
            api.publish_cli_status(Ok(backend_protocol::CliStatusResponse {
                agents: vec![backend_protocol::CliStatus {
                    name: "antigravity".into(),
                    found: true,
                    path: Some("/opt/homebrew/bin/agy".into()),
                    source: Some("/opt/homebrew/bin/agy".into()),
                    version: Some("1.5.18".into()),
                    install_hint: String::new(),
                }],
                server_version: "0.1.63".into(),
                latest_release: None,
                update_available: false,
            }));
            shell.update(cx, |shell, cx| {
                shell.open_settings(cx);
                shell.set_settings_section(crate::settings_view::SettingsSection::Agents, cx);
            });
        });
        pump_feed(&clock, cx);

        assert_laid_out(
            &shell,
            cx,
            &names(&[
                "settings.default.agent-menu",
                "settings.default.model-menu",
                "settings.default.reasoning-menu",
            ]),
        );

        // Pick a default reasoning effort for Codex.
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.toggle_settings_menu(crate::settings_view::SettingsMenu::DefaultReasoning, cx)
            })
        });
        cx.run_until_parked();
        assert_laid_out(
            &shell,
            cx,
            &names(&[
                "settings.default.reasoning:",
                "settings.default.reasoning:high",
                "settings.default.reasoning:xhigh",
            ]),
        );

        let effort_request = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.handle_default_profile_accessibility("settings.default.reasoning:high", cx);
            });
            let api = shell.read(cx).api.clone();
            let req = api.drain_executor_profile_update();
            let mut updated = initial_envelope.clone();
            updated.profile.reasoning_effort = Some(ReasoningEffort::High);
            api.publish_executor_profile_update(Ok(updated));
            req
        });
        pump_feed(&clock, cx);
        assert_eq!(
            effort_request,
            Some(backend_protocol::UpdateExecutorProfileRequest {
                reasoning_effort: Some(Some(ReasoningEffort::High)),
                ..Default::default()
            })
        );

        // Open the default agent picker, verify Antigravity is listed, and select it.
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.toggle_settings_menu(crate::settings_view::SettingsMenu::DefaultAgent, cx)
            })
        });
        cx.run_until_parked();
        assert_laid_out(&shell, cx, &names(&["settings.default.agent:antigravity"]));

        let agy_request = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell
                    .handle_default_profile_accessibility("settings.default.agent:antigravity", cx);
            });
            let api = shell.read(cx).api.clone();
            let req = api.drain_executor_profile_update();
            let mut updated = initial_envelope.clone();
            updated.profile = ExecutorProfileId {
                executor: BaseCodingAgent::Antigravity,
                variant: None,
                model: None,
                reasoning_effort: None,
                speed: None,
            };
            api.publish_executor_profile_update(Ok(updated));
            req
        });
        pump_feed(&clock, cx);
        assert_eq!(
            agy_request,
            Some(backend_protocol::UpdateExecutorProfileRequest {
                executor: Some(BaseCodingAgent::Antigravity),
                variant: Some(None),
                ..Default::default()
            })
        );

        // Open the default model picker for Antigravity and pick a model.
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.toggle_settings_menu(crate::settings_view::SettingsMenu::DefaultModel, cx)
            })
        });
        cx.run_until_parked();
        assert_laid_out(
            &shell,
            cx,
            &names(&[
                "settings.default.model:",
                "settings.default.model:gemini-4-carbon-high",
            ]),
        );

        let model_request = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.handle_default_profile_accessibility(
                    "settings.default.model:gemini-4-carbon-high",
                    cx,
                );
            });
            shell.read(cx).api.drain_executor_profile_update()
        });
        assert_eq!(
            model_request,
            Some(backend_protocol::UpdateExecutorProfileRequest {
                model: Some(Some("gemini-4-carbon-high".into())),
                reasoning_effort: Some(None),
                ..Default::default()
            })
        );
    }
}
