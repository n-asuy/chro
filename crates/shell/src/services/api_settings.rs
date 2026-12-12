use backend_protocol::{
    AppearanceConfig, EditorConfig, NotificationConfig, PreferencesPayload,
    UpdateAppearanceConfigRequest, UpdateEditorConfigRequest, UpdateNotificationConfigRequest,
    UpdatePreferencesRequest,
};

use super::{
    AppearanceConfigState, EditorConfigState, NotificationConfigState, PreferencesState,
    SharedApiState,
};

impl SharedApiState {
    pub fn request_appearance_config(&self) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if matches!(
            *inner.settings.appearance_config,
            AppearanceConfigState::Loading(_)
        ) {
            return false;
        }
        let previous = inner.settings.appearance_config.current().cloned();
        inner
            .settings
            .appearance_config
            .set(AppearanceConfigState::Loading(previous));
        inner.settings.pending_appearance_config_refresh = true;
        self.bump_ui_revision(&mut inner);
        true
    }

    pub fn request_appearance_config_update(&self, request: UpdateAppearanceConfigRequest) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let previous = inner
            .settings
            .appearance_config
            .current()
            .cloned()
            .unwrap_or(AppearanceConfig {
                retained: Default::default(),
                theme: backend_protocol::AppTheme::System,
            });
        let mut optimistic = previous.clone();
        if let Some(theme) = request.theme {
            optimistic.theme = theme;
        }
        if inner.settings.appearance_config_rollback.is_none() {
            inner.settings.appearance_config_rollback = Some(previous);
        }
        inner
            .settings
            .appearance_config
            .set(AppearanceConfigState::Loading(Some(optimistic)));
        let pending = inner
            .settings
            .pending_appearance_config_update
            .get_or_insert(UpdateAppearanceConfigRequest {
                accent: None,
                theme: None,
            });
        if request.theme.is_some() {
            pending.theme = request.theme;
        }
        self.bump_ui_revision(&mut inner);
        true
    }

    pub fn drain_appearance_config_refresh(&self) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if inner.settings.appearance_in_flight {
            return false;
        }
        let pending = std::mem::take(&mut inner.settings.pending_appearance_config_refresh);
        inner.settings.appearance_in_flight = pending;
        pending
    }

    pub fn drain_appearance_config_update(&self) -> Option<UpdateAppearanceConfigRequest> {
        let mut inner = self.inner.lock().unwrap();
        if inner.settings.appearance_in_flight {
            return None;
        }
        let request = inner.settings.pending_appearance_config_update.take();
        inner.settings.appearance_in_flight = request.is_some();
        request
    }

    pub fn publish_appearance_config(&self, result: Result<AppearanceConfig, String>) {
        let mut inner = self.inner.lock().unwrap();
        inner.settings.appearance_in_flight = false;
        match result {
            Ok(mut config) => {
                inner.settings.appearance_config_rollback = Some(config.clone());
                if let Some(request) = &inner.settings.pending_appearance_config_update {
                    if let Some(theme) = request.theme {
                        config.theme = theme;
                    }
                    inner
                        .settings
                        .appearance_config
                        .set(AppearanceConfigState::Loading(Some(config)));
                } else {
                    inner.settings.appearance_config_rollback = None;
                    inner
                        .settings
                        .appearance_config
                        .set(AppearanceConfigState::Ready(config));
                }
            }
            Err(error) => {
                if inner.settings.pending_appearance_config_update.is_none() {
                    let next_state = AppearanceConfigState::Failed {
                        last_good: inner.settings.appearance_config_rollback.take(),
                        error,
                    };
                    inner.settings.appearance_config.set(next_state);
                }
            }
        }
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_editor_config(&self) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if matches!(*inner.settings.editor_config, EditorConfigState::Loading(_)) {
            return false;
        }
        let previous = inner.settings.editor_config.current().cloned();
        inner
            .settings
            .editor_config
            .set(EditorConfigState::Loading(previous));
        inner.settings.pending_editor_config_refresh = true;
        self.bump_ui_revision(&mut inner);
        true
    }

    pub fn request_editor_config_update(&self, request: UpdateEditorConfigRequest) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if request == UpdateEditorConfigRequest::default() {
            return false;
        }
        let previous = inner
            .settings
            .editor_config
            .current()
            .cloned()
            .unwrap_or_default();
        let mut optimistic = previous.clone();
        apply_editor_patch(&mut optimistic, &request);
        if inner.settings.editor_config_rollback.is_none() {
            inner.settings.editor_config_rollback = Some(previous);
        }
        inner
            .settings
            .editor_config
            .set(EditorConfigState::Loading(Some(optimistic)));
        inner.settings.pending_editor_config_update =
            Some(match inner.settings.pending_editor_config_update.take() {
                None => request,
                Some(old) => UpdateEditorConfigRequest {
                    font_size: request.font_size.or(old.font_size),
                    font_family: request.font_family.or(old.font_family),
                    line_height: request.line_height.or(old.line_height),
                    show_line_numbers: request.show_line_numbers.or(old.show_line_numbers),
                    line_wrapping: request.line_wrapping.or(old.line_wrapping),
                    tab_size: request.tab_size.or(old.tab_size),
                    indent_with_spaces: request.indent_with_spaces.or(old.indent_with_spaces),
                    vim_mode: request.vim_mode.or(old.vim_mode),
                },
            });
        self.bump_ui_revision(&mut inner);
        true
    }

    pub fn drain_editor_config_refresh(&self) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if inner.settings.editor_in_flight {
            return false;
        }
        let pending = std::mem::take(&mut inner.settings.pending_editor_config_refresh);
        inner.settings.editor_in_flight = pending;
        inner.settings.editor_in_flight_update = false;
        pending
    }

    pub fn drain_editor_config_update(&self) -> Option<UpdateEditorConfigRequest> {
        let mut inner = self.inner.lock().unwrap();
        if inner.settings.editor_in_flight {
            return None;
        }
        let request = inner.settings.pending_editor_config_update.take();
        inner.settings.editor_in_flight = request.is_some();
        inner.settings.editor_in_flight_update = request.is_some();
        request
    }

    pub fn publish_editor_config(&self, result: Result<EditorConfig, String>) {
        let mut inner = self.inner.lock().unwrap();
        let saving = inner.settings.editor_in_flight_update;
        inner.settings.editor_in_flight = false;
        inner.settings.editor_in_flight_update = false;
        match result {
            Ok(mut config) => {
                inner.settings.editor_config_rollback = Some(config.clone());
                if let Some(request) = &inner.settings.pending_editor_config_update {
                    apply_editor_patch(&mut config, request);
                    inner
                        .settings
                        .editor_config
                        .set(EditorConfigState::Loading(Some(config)));
                } else {
                    inner.settings.editor_config_rollback = None;
                    inner
                        .settings
                        .editor_config
                        .set(EditorConfigState::Ready(config));
                }
            }
            Err(error) => {
                if inner.settings.pending_editor_config_update.is_none() {
                    let next_state = EditorConfigState::Failed {
                        last_good: inner
                            .settings
                            .editor_config_rollback
                            .take()
                            .or_else(|| inner.settings.editor_config.current().cloned()),
                        error,
                        saving,
                    };
                    inner.settings.editor_config.set(next_state);
                }
            }
        }
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_preferences(&self) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if matches!(*inner.settings.preferences, PreferencesState::Loading(_)) {
            return false;
        }
        let previous = inner.settings.preferences.current().cloned();
        inner
            .settings
            .preferences
            .set(PreferencesState::Loading(previous));
        inner.settings.pending_preferences_refresh = true;
        self.bump_ui_revision(&mut inner);
        true
    }

    pub fn request_preferences_update(&self, request: UpdatePreferencesRequest) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if matches!(*inner.settings.preferences, PreferencesState::Loading(_))
            || inner.settings.pending_preferences_update.is_some()
        {
            return false;
        }
        let Some(previous) = inner.settings.preferences.current().cloned() else {
            return false;
        };
        let mut optimistic = previous.clone();
        optimistic.language = request.language;
        if let Some(show_hidden_entries) = request.show_hidden_entries {
            optimistic.show_hidden_entries = show_hidden_entries;
        }
        inner
            .settings
            .preferences
            .set(PreferencesState::Loading(Some(optimistic)));
        inner.settings.preferences_rollback = Some(previous);
        inner.settings.pending_preferences_update = Some(request);
        self.bump_ui_revision(&mut inner);
        true
    }

    pub fn drain_preferences_refresh(&self) -> bool {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .settings
                .pending_preferences_refresh,
        )
    }

    pub fn drain_preferences_update(&self) -> Option<UpdatePreferencesRequest> {
        self.inner
            .lock()
            .unwrap()
            .settings
            .pending_preferences_update
            .take()
    }

    pub fn publish_preferences(&self, result: Result<PreferencesPayload, String>) {
        let mut inner = self.inner.lock().unwrap();
        let saving = inner.settings.preferences_rollback.is_some();
        let next_state = match result {
            Ok(preferences) => {
                inner.settings.preferences_rollback = None;
                PreferencesState::Ready(preferences)
            }
            Err(error) => PreferencesState::Failed {
                last_good: inner.settings.preferences_rollback.take(),
                error,
                saving,
            },
        };
        inner.settings.preferences.set(next_state);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_notification_config(&self) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if matches!(
            *inner.settings.notification_config,
            NotificationConfigState::Loading(_)
        ) {
            return false;
        }
        let previous = inner.settings.notification_config.current().cloned();
        inner
            .settings
            .notification_config
            .set(NotificationConfigState::Loading(previous));
        inner.settings.pending_notification_config_refresh = true;
        self.bump_ui_revision(&mut inner);
        true
    }

    pub fn request_notification_config_update(
        &self,
        request: UpdateNotificationConfigRequest,
    ) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if matches!(
            *inner.settings.notification_config,
            NotificationConfigState::Loading(_)
        ) || inner.settings.pending_notification_config_update.is_some()
        {
            return false;
        }
        let previous = inner
            .settings
            .notification_config
            .current()
            .cloned()
            .unwrap_or_default();
        let mut optimistic = previous.clone();
        if let Some(enabled) = request.enabled {
            optimistic.enabled = enabled;
        }
        if let Some(on_task_complete) = request.on_task_complete {
            optimistic.on_task_complete = on_task_complete;
        }
        if let Some(on_input_needed) = request.on_input_needed {
            optimistic.on_input_needed = on_input_needed;
        }
        inner
            .settings
            .notification_config
            .set(NotificationConfigState::Loading(Some(optimistic)));
        inner.settings.notification_config_rollback = Some(previous);
        inner.settings.pending_notification_config_update = Some(request);
        self.bump_ui_revision(&mut inner);
        true
    }

    pub fn drain_notification_config_refresh(&self) -> bool {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .settings
                .pending_notification_config_refresh,
        )
    }

    pub fn drain_notification_config_update(&self) -> Option<UpdateNotificationConfigRequest> {
        self.inner
            .lock()
            .unwrap()
            .settings
            .pending_notification_config_update
            .take()
    }

    pub fn publish_notification_config(&self, result: Result<NotificationConfig, String>) {
        let mut inner = self.inner.lock().unwrap();
        let next_state = match result {
            Ok(config) => {
                inner.settings.notification_config_rollback = None;
                NotificationConfigState::Ready(config)
            }
            Err(error) => NotificationConfigState::Failed {
                last_good: inner.settings.notification_config_rollback.take(),
                error,
            },
        };
        inner.settings.notification_config.set(next_state);
        self.bump_ui_revision(&mut inner);
    }
}

fn apply_editor_patch(config: &mut EditorConfig, request: &UpdateEditorConfigRequest) {
    if let Some(value) = request.font_size {
        config.font_size = value;
    }
    if let Some(value) = request.font_family.clone() {
        config.font_family = value;
    }
    if let Some(value) = request.line_height {
        config.line_height = value;
    }
    if let Some(value) = request.show_line_numbers {
        config.show_line_numbers = value;
    }
    if let Some(value) = request.line_wrapping {
        config.line_wrapping = value;
    }
    if let Some(value) = request.tab_size {
        config.tab_size = value;
    }
    if let Some(value) = request.indent_with_spaces {
        config.indent_with_spaces = value;
    }
    if let Some(value) = request.vim_mode {
        config.vim_mode = value;
    }
}
