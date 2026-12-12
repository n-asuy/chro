//! Optimistic settings with rollback.

use super::*;

#[test]
fn editor_config_refresh_and_updates_are_serialized_through_the_feed() {
    let (api, mut feeds) = SharedApiState::new();
    assert!(api.request_editor_config());
    assert!(!api.request_editor_config());
    assert!(api.drain_editor_config_refresh());
    assert!(!api.drain_editor_config_refresh());

    let initial = EditorConfig::default();
    api.publish_editor_config(Ok(initial.clone()));
    let ready = feeds.take().unwrap();
    assert_eq!(
        ready.settings.editor_config,
        Some(EditorConfigState::Ready(initial.clone()))
    );

    assert!(api.request_editor_config_update(UpdateEditorConfigRequest {
        font_size: Some(18),
        line_height: Some(1.8),
        ..UpdateEditorConfigRequest::default()
    }));
    assert!(!api.request_editor_config_update(UpdateEditorConfigRequest::default()));
    let loading = feeds.take().unwrap();
    assert_eq!(
        loading.settings.editor_config,
        Some(EditorConfigState::Loading(Some(EditorConfig {
            font_size: 18,
            line_height: 1.8,
            ..initial
        })))
    );
    let request = api.drain_editor_config_update().unwrap();
    assert_eq!(request.font_size, Some(18));
    assert_eq!(request.line_height, Some(1.8));

    let updated = EditorConfig {
        font_size: 18,
        line_height: 1.8,
        ..EditorConfig::default()
    };
    api.publish_editor_config(Ok(updated.clone()));
    let complete = feeds.take().unwrap();
    assert_eq!(
        complete.settings.editor_config,
        Some(EditorConfigState::Ready(updated))
    );
}

#[test]
fn appearance_updates_preview_optimistically_and_roll_back_on_failure() {
    let (api, mut feeds) = SharedApiState::new();
    assert!(api.request_appearance_config());
    assert!(!api.request_appearance_config());
    assert!(api.drain_appearance_config_refresh());

    let initial = AppearanceConfig {
        retained: Default::default(),
        theme: backend_protocol::AppTheme::System,
    };
    api.publish_appearance_config(Ok(initial.clone()));
    let ready = feeds.take().unwrap();
    assert_eq!(
        ready.settings.appearance_config,
        Some(AppearanceConfigState::Ready(initial.clone()))
    );

    assert!(
        api.request_appearance_config_update(UpdateAppearanceConfigRequest {
            accent: None,
            theme: Some(backend_protocol::AppTheme::Dark),
        })
    );
    assert!(
        api.request_appearance_config_update(UpdateAppearanceConfigRequest {
            accent: None,
            theme: Some(backend_protocol::AppTheme::Light),
        })
    );
    let loading = feeds.take().unwrap();
    assert_eq!(
        loading.settings.appearance_config,
        Some(AppearanceConfigState::Loading(Some(AppearanceConfig {
            retained: Default::default(),
            theme: backend_protocol::AppTheme::Light,
        })))
    );
    let request = api.drain_appearance_config_update().unwrap();
    assert_eq!(request.theme, Some(backend_protocol::AppTheme::Light));

    api.publish_appearance_config(Err("save failed".into()));
    let failed = feeds.take().unwrap();
    assert_eq!(
        failed.settings.appearance_config,
        Some(AppearanceConfigState::Failed {
            last_good: Some(initial),
            error: "save failed".into(),
        })
    );
}

#[test]
fn notification_config_updates_optimistically_and_roll_back_on_failure() {
    let (api, mut feeds) = SharedApiState::new();
    assert!(api.request_notification_config());
    assert!(!api.request_notification_config());
    assert!(api.drain_notification_config_refresh());

    let initial = NotificationConfig::default();
    api.publish_notification_config(Ok(initial.clone()));
    let ready = feeds.take().unwrap();
    assert_eq!(
        ready.settings.notification_config,
        Some(NotificationConfigState::Ready(initial.clone()))
    );

    assert!(
        api.request_notification_config_update(UpdateNotificationConfigRequest {
            enabled: None,
            on_task_complete: Some(false),
            on_input_needed: None,
        })
    );
    let loading = feeds.take().unwrap();
    assert_eq!(
        loading.settings.notification_config,
        Some(NotificationConfigState::Loading(Some(NotificationConfig {
            on_task_complete: false,
            ..initial.clone()
        })))
    );
    let request = api.drain_notification_config_update().unwrap();
    assert_eq!(request.on_task_complete, Some(false));

    api.publish_notification_config(Err("save failed".into()));
    let failed = feeds.take().unwrap();
    assert_eq!(
        failed.settings.notification_config,
        Some(NotificationConfigState::Failed {
            last_good: Some(initial),
            error: "save failed".into(),
        })
    );
}

#[test]
fn general_preferences_update_optimistically_and_roll_back_losslessly() {
    let (api, mut feeds) = SharedApiState::new();
    assert!(api.request_preferences());
    assert!(!api.request_preferences());
    assert!(api.drain_preferences_refresh());

    let initial = PreferencesPayload {
        language: backend_protocol::LanguagePreference::En,
        show_hidden_entries: false,
    };
    api.publish_preferences(Ok(initial.clone()));
    let ready = feeds.take().unwrap();
    assert_eq!(
        ready.settings.preferences,
        Some(PreferencesState::Ready(initial.clone()))
    );

    assert!(api.request_preferences_update(UpdatePreferencesRequest {
        language: backend_protocol::LanguagePreference::Ja,
        show_hidden_entries: Some(true),
    }));
    let loading = feeds.take().unwrap();
    assert!(matches!(
        loading.settings.preferences,
        Some(PreferencesState::Loading(Some(ref value)))
            if value.language == backend_protocol::LanguagePreference::Ja
                && value.show_hidden_entries

    ));
    let request = api.drain_preferences_update().unwrap();
    assert_eq!(request.show_hidden_entries, Some(true));

    api.publish_preferences(Err("save failed".into()));
    let failed = feeds.take().unwrap();
    assert_eq!(
        failed.settings.preferences,
        Some(PreferencesState::Failed {
            last_good: Some(initial),
            error: "save failed".into(),
            saving: true,
        })
    );
}

#[test]
fn appearance_keeps_the_latest_edit_during_initial_load_and_save() {
    let (api, mut feeds) = SharedApiState::new();
    let mut current_theme = || {
        feeds
            .take()
            .unwrap()
            .settings
            .appearance_config
            .as_ref()
            .and_then(|state| state.current())
            .unwrap()
            .theme
    };
    assert!(api.request_appearance_config());
    assert!(api.drain_appearance_config_refresh());
    assert!(
        api.request_appearance_config_update(UpdateAppearanceConfigRequest {
            accent: None,
            theme: Some(backend_protocol::AppTheme::Dark),
        })
    );
    api.publish_appearance_config(Ok(AppearanceConfig {
        retained: Default::default(),
        theme: backend_protocol::AppTheme::System,
    }));
    assert_eq!(current_theme(), backend_protocol::AppTheme::Dark);
    let first = api.drain_appearance_config_update().unwrap();
    assert!(
        api.request_appearance_config_update(UpdateAppearanceConfigRequest {
            accent: None,
            theme: Some(backend_protocol::AppTheme::Light),
        })
    );
    api.publish_appearance_config(Ok(AppearanceConfig {
        retained: Default::default(),
        theme: first.theme.unwrap(),
    }));
    assert_eq!(current_theme(), backend_protocol::AppTheme::Light);
    let last = api.drain_appearance_config_update().unwrap();
    assert_eq!(last.theme, Some(backend_protocol::AppTheme::Light));
    api.publish_appearance_config(Ok(AppearanceConfig {
        retained: Default::default(),
        theme: backend_protocol::AppTheme::Light,
    }));
    assert!(matches!(
        feeds.take().unwrap().settings.appearance_config,
        Some(AppearanceConfigState::Ready(_))
    ));
}

#[test]
fn editor_retains_a_later_optimistic_edit_and_rolls_back_to_the_acknowledged_value() {
    let (api, mut feeds) = SharedApiState::new();
    api.publish_editor_config(Ok(EditorConfig::default()));
    assert!(api.request_editor_config_update(UpdateEditorConfigRequest {
        font_size: Some(18),
        ..Default::default()
    }));
    let first = api.drain_editor_config_update().unwrap();
    assert_eq!(first.font_size, Some(18));
    assert!(api.request_editor_config_update(UpdateEditorConfigRequest {
        line_height: Some(1.9),
        ..Default::default()
    }));
    let current = feeds
        .take()
        .unwrap()
        .settings
        .editor_config
        .as_ref()
        .and_then(|state| state.current())
        .unwrap()
        .clone();
    assert_eq!((current.font_size, current.line_height), (18, 1.9));
    let acknowledged = EditorConfig {
        font_size: 18,
        ..Default::default()
    };
    api.publish_editor_config(Ok(acknowledged.clone()));
    assert_eq!(
        feeds.take().unwrap().settings.editor_config,
        None,
        "the later edit stays shown, so the window has nothing to apply"
    );
    assert_eq!(
        api.inner
            .lock()
            .unwrap()
            .settings
            .editor_config
            .current()
            .unwrap()
            .line_height,
        1.9
    );
    assert_eq!(
        api.drain_editor_config_update().unwrap().line_height,
        Some(1.9)
    );
    api.publish_editor_config(Err("rejected".into()));
    assert_eq!(
        feeds.take().unwrap().settings.editor_config,
        Some(EditorConfigState::Failed {
            last_good: Some(acknowledged),
            error: "rejected".into(),
            saving: true
        })
    );
}
