//! Optimistic settings with rollback.

use super::*;

#[test]
fn editor_config_refresh_and_updates_are_serialized_through_the_feed() {
    let api = SharedApiState::new();
    assert!(api.request_editor_config());
    assert!(!api.request_editor_config());
    assert!(api.drain_editor_config_refresh());
    assert!(!api.drain_editor_config_refresh());

    let initial = EditorConfig::default();
    api.publish_editor_config(Ok(initial.clone()));
    let ready = api.ui_feed_if_newer(0).unwrap();
    assert_eq!(
        ready.editor_config,
        EditorConfigState::Ready(initial.clone())
    );

    assert!(api.request_editor_config_update(UpdateEditorConfigRequest {
        font_size: Some(18),
        line_height: Some(1.8),
        ..UpdateEditorConfigRequest::default()
    }));
    assert!(!api.request_editor_config_update(UpdateEditorConfigRequest::default()));
    let loading = api.ui_feed_if_newer(ready.revision).unwrap();
    assert_eq!(
        loading.editor_config,
        EditorConfigState::Loading(Some(EditorConfig {
            font_size: 18,
            line_height: 1.8,
            ..initial
        }))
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
    let complete = api.ui_feed_if_newer(loading.revision).unwrap();
    assert_eq!(complete.editor_config, EditorConfigState::Ready(updated));
}

#[test]
fn appearance_updates_preview_optimistically_and_roll_back_on_failure() {
    let api = SharedApiState::new();
    assert!(api.request_appearance_config());
    assert!(!api.request_appearance_config());
    assert!(api.drain_appearance_config_refresh());

    let initial = AppearanceConfig {
        theme: backend_protocol::AppTheme::System,
    };
    api.publish_appearance_config(Ok(initial.clone()));
    let ready = api.ui_feed_if_newer(0).unwrap();
    assert_eq!(
        ready.appearance_config,
        AppearanceConfigState::Ready(initial.clone())
    );

    assert!(
        api.request_appearance_config_update(UpdateAppearanceConfigRequest {
            theme: Some(backend_protocol::AppTheme::Dark),
        })
    );
    assert!(
        api.request_appearance_config_update(UpdateAppearanceConfigRequest {
            theme: Some(backend_protocol::AppTheme::Light),
        })
    );
    let loading = api.ui_feed_if_newer(ready.revision).unwrap();
    assert_eq!(
        loading.appearance_config,
        AppearanceConfigState::Loading(Some(AppearanceConfig {
            theme: backend_protocol::AppTheme::Light,
        }))
    );
    let request = api.drain_appearance_config_update().unwrap();
    assert_eq!(request.theme, Some(backend_protocol::AppTheme::Light));

    api.publish_appearance_config(Err("save failed".into()));
    let failed = api.ui_feed_if_newer(loading.revision).unwrap();
    assert_eq!(
        failed.appearance_config,
        AppearanceConfigState::Failed {
            last_good: Some(initial),
            error: "save failed".into(),
        }
    );
}

#[test]
fn notification_config_updates_optimistically_and_roll_back_on_failure() {
    let api = SharedApiState::new();
    assert!(api.request_notification_config());
    assert!(!api.request_notification_config());
    assert!(api.drain_notification_config_refresh());

    let initial = NotificationConfig::default();
    api.publish_notification_config(Ok(initial.clone()));
    let ready = api.ui_feed_if_newer(0).unwrap();
    assert_eq!(
        ready.notification_config,
        NotificationConfigState::Ready(initial.clone())
    );

    assert!(
        api.request_notification_config_update(UpdateNotificationConfigRequest {
            enabled: None,
            on_task_complete: Some(false),
            on_input_needed: None,
        })
    );
    let loading = api.ui_feed_if_newer(ready.revision).unwrap();
    assert_eq!(
        loading.notification_config,
        NotificationConfigState::Loading(Some(NotificationConfig {
            on_task_complete: false,
            ..initial.clone()
        }))
    );
    let request = api.drain_notification_config_update().unwrap();
    assert_eq!(request.on_task_complete, Some(false));

    api.publish_notification_config(Err("save failed".into()));
    let failed = api.ui_feed_if_newer(loading.revision).unwrap();
    assert_eq!(
        failed.notification_config,
        NotificationConfigState::Failed {
            last_good: Some(initial),
            error: "save failed".into(),
        }
    );
}

#[test]
fn general_preferences_update_optimistically_and_roll_back_losslessly() {
    let api = SharedApiState::new();
    assert!(api.request_preferences());
    assert!(!api.request_preferences());
    assert!(api.drain_preferences_refresh());

    let initial = PreferencesPayload {
        language: backend_protocol::LanguagePreference::En,
        show_hidden_entries: false,
    };
    api.publish_preferences(Ok(initial.clone()));
    let ready = api.ui_feed_if_newer(0).unwrap();
    assert_eq!(ready.preferences, PreferencesState::Ready(initial.clone()));

    assert!(api.request_preferences_update(UpdatePreferencesRequest {
        language: backend_protocol::LanguagePreference::Ja,
        show_hidden_entries: Some(true),
    }));
    let loading = api.ui_feed_if_newer(ready.revision).unwrap();
    assert!(matches!(
        loading.preferences,
        PreferencesState::Loading(Some(ref value))
            if value.language == backend_protocol::LanguagePreference::Ja
                && value.show_hidden_entries

    ));
    let request = api.drain_preferences_update().unwrap();
    assert_eq!(request.show_hidden_entries, Some(true));

    api.publish_preferences(Err("save failed".into()));
    let failed = api.ui_feed_if_newer(loading.revision).unwrap();
    assert_eq!(
        failed.preferences,
        PreferencesState::Failed {
            last_good: Some(initial),
            error: "save failed".into(),
            saving: true,
        }
    );
}

#[test]
fn appearance_keeps_the_latest_edit_during_initial_load_and_save() {
    let api = SharedApiState::new();
    let current_theme = |api: &SharedApiState| {
        api.ui_feed_if_newer(0)
            .unwrap()
            .appearance_config
            .current()
            .unwrap()
            .theme
    };
    assert!(api.request_appearance_config());
    assert!(api.drain_appearance_config_refresh());
    assert!(
        api.request_appearance_config_update(UpdateAppearanceConfigRequest {
            theme: Some(backend_protocol::AppTheme::Dark),
        })
    );
    api.publish_appearance_config(Ok(AppearanceConfig {
        theme: backend_protocol::AppTheme::System,
    }));
    assert_eq!(current_theme(&api), backend_protocol::AppTheme::Dark);
    let first = api.drain_appearance_config_update().unwrap();
    assert!(
        api.request_appearance_config_update(UpdateAppearanceConfigRequest {
            theme: Some(backend_protocol::AppTheme::Light),
        })
    );
    api.publish_appearance_config(Ok(AppearanceConfig {
        theme: first.theme.unwrap(),
    }));
    assert_eq!(current_theme(&api), backend_protocol::AppTheme::Light);
    let last = api.drain_appearance_config_update().unwrap();
    assert_eq!(last.theme, Some(backend_protocol::AppTheme::Light));
    api.publish_appearance_config(Ok(AppearanceConfig {
        theme: backend_protocol::AppTheme::Light,
    }));
    assert!(matches!(
        api.ui_feed_if_newer(0).unwrap().appearance_config,
        AppearanceConfigState::Ready(_)
    ));
}

#[test]
fn editor_retains_a_later_optimistic_edit_and_rolls_back_to_the_acknowledged_value() {
    let api = SharedApiState::new();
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
    let current = api
        .ui_feed_if_newer(0)
        .unwrap()
        .editor_config
        .current()
        .unwrap()
        .clone();
    assert_eq!((current.font_size, current.line_height), (18, 1.9));
    let acknowledged = EditorConfig {
        font_size: 18,
        ..Default::default()
    };
    api.publish_editor_config(Ok(acknowledged.clone()));
    assert_eq!(
        api.ui_feed_if_newer(0)
            .unwrap()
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
        api.ui_feed_if_newer(0).unwrap().editor_config,
        EditorConfigState::Failed {
            last_good: Some(acknowledged),
            error: "rejected".into(),
            saving: true
        }
    );
}
