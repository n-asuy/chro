//! Black-box restart matrix for every server-owned desktop preference family.
//!
//! This fixture uses only the pinned original sidecar and typed clients. It
//! proves that global preferences and renderer-independent UI-state keys share
//! the authoritative sidecar store without collapsing their scopes.

use std::path::Path;
use std::time::Duration;

use backend_client::{
    start, AppTheme, BackendConfig, BackendHandle, LanguagePreference,
    UpdateAppearanceConfigRequest, UpdateEditorConfigRequest, UpdateNotificationConfigRequest,
    UpdatePreferencesRequest,
};

fn configured_server() -> Option<std::path::PathBuf> {
    let binary = std::env::var_os(backend_client::process::SERVER_BIN_ENV)?;
    if std::env::var_os(backend_client::process::SERVER_DB_ENV).is_some() {
        eprintln!("skipped: unset CHRO_GPUI_SERVER_DB so the test can isolate its database");
        return None;
    }
    Some(binary.into())
}

async fn start_at(
    binary: &Path,
    db_path: &Path,
    config_path: &Path,
) -> backend_client::ServerProcess {
    let mut config = BackendConfig::new(db_path.to_path_buf());
    config.binary = Some(binary.to_path_buf());
    config.config_path = Some(config_path.to_path_buf());
    config.health_deadline = Duration::from_secs(30);
    start(config, BackendHandle::new())
        .await
        .expect("pinned sidecar reaches ready")
}

#[tokio::test]
#[ignore = "requires CHRO_GPUI_SERVER_BIN and an isolated database"]
async fn preferences_and_scoped_ui_state_survive_restart_without_cross_key_loss() {
    tokio::task::LocalSet::new().run_until(async {
        let _driver_runtime = backend_api::test_support::install_tokio();
    let _environment = super::support::real_server_environment().await;
    let binary = configured_server()
        .expect("set CHRO_GPUI_SERVER_BIN and unset CHRO_GPUI_SERVER_DB to run this ignored test");
    let temp = tempfile::tempdir().expect("temporary sidecar store");
    let db_path = temp.path().join("server.db");
    let config_path = temp.path().join("config/config.json");

    // The original sidecar deliberately keeps preferences outside its SQLite
    // database. Give this integration-test process a child-only config root so
    // a black-box restart test can never read or mutate the desktop user's
    // real Chro preferences.
    let mut first_process = start_at(&binary, &db_path, &config_path).await;
    let client = backend_client::native_client(first_process.base_url());
    client
        .update_preferences(&UpdatePreferencesRequest {
            language: LanguagePreference::Ja,
            show_hidden_entries: Some(true),
        })
        .await
        .expect("update preferences");
    client
        .update_appearance_config(&UpdateAppearanceConfigRequest { accent: None,
            theme: Some(AppTheme::Dark),
        })
        .await
        .expect("update appearance");
    client
        .update_editor_config(&UpdateEditorConfigRequest {
            font_size: Some(18),
            font_family: Some(Some("SF Mono".into())),
            line_height: Some(1.8),
            show_line_numbers: Some(true),
            line_wrapping: Some(false),
            tab_size: Some(2),
            indent_with_spaces: Some(false),
            vim_mode: Some(true),
        })
        .await
        .expect("update editor");
    client
        .update_notification_config(&UpdateNotificationConfigRequest {
            enabled: Some(false),
            on_task_complete: Some(false),
            on_input_needed: Some(true),
        })
        .await
        .expect("update notifications");

    let expected_ui_state = serde_json::Map::from_iter([
        (
            "draft:tab-a".into(),
            serde_json::json!({"version": 1, "parts": [{"type": "text", "content": "日本語 draft"}]}),
        ),
        (
            "session-last-viewed-v1".into(),
            serde_json::json!({"task-a": 1_785_700_000_000_i64}),
        ),
        (
            "session-pins-v1".into(),
            serde_json::json!({"task-a": 1_785_700_000_001_i64}),
        ),
        (
            "session-project-sort-v1".into(),
            serde_json::json!("name-asc"),
        ),
        (
            "recent-projects-v1".into(),
            serde_json::json!([{"path": "/tmp/project-a", "name": "Project A"}]),
        ),
    ]);
    assert_eq!(
        client
            .update_ui_state(&expected_ui_state)
            .await
            .expect("store scoped UI state"),
        expected_ui_state
    );
    first_process.shutdown().await.expect("first shutdown");
    let mut stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&config_path).unwrap()).unwrap();
    stored["analytics_enabled"] = serde_json::json!(false);
    stored["telemetry_id"] = serde_json::json!("legacy-installation");
    stored["future_client"] = serde_json::json!({"value": 7});
    std::fs::write(&config_path, serde_json::to_vec(&stored).unwrap()).unwrap();

    let mut second_process = start_at(&binary, &db_path, &config_path).await;
    let restarted = backend_client::native_client(second_process.base_url());
    let preferences = restarted
        .preferences()
        .await
        .expect("restarted preferences")
        .preferences;
    assert_eq!(preferences.language, LanguagePreference::Ja);
    assert!(preferences.show_hidden_entries);

    let appearance = restarted
        .appearance_config()
        .await
        .expect("restarted appearance")
        .appearance;
    assert_eq!(appearance.theme, AppTheme::Dark);

    let editor = restarted
        .editor_config()
        .await
        .expect("restarted editor")
        .editor;
    assert_eq!(editor.font_size, 18);
    assert_eq!(editor.font_family.as_deref(), Some("SF Mono"));
    assert_eq!(editor.line_height, 1.8);
    assert!(editor.show_line_numbers);
    assert!(!editor.line_wrapping);
    assert_eq!(editor.tab_size, 2);
    assert!(!editor.indent_with_spaces);
    assert!(editor.vim_mode);

    let notifications = restarted
        .notification_config()
        .await
        .expect("restarted notifications")
        .notifications;
    assert!(!notifications.enabled);
    assert!(!notifications.on_task_complete);
    assert!(notifications.on_input_needed);
    assert_eq!(
        restarted.get_ui_state().await.expect("restarted UI state"),
        expected_ui_state
    );

    let mut removal = serde_json::Map::new();
    removal.insert("draft:tab-a".into(), serde_json::Value::Null);
    let without_draft = restarted
        .update_ui_state(&removal)
        .await
        .expect("remove only one scoped key");
    assert!(!without_draft.contains_key("draft:tab-a"));
    assert_eq!(without_draft.len(), expected_ui_state.len() - 1);
    second_process.shutdown().await.expect("second shutdown");

    let mut third_process = start_at(&binary, &db_path, &config_path).await;
    let third = backend_client::native_client(third_process.base_url());
    assert_eq!(
        third.get_ui_state().await.expect("post-removal restart"),
        without_draft
    );
    third_process.shutdown().await.expect("third shutdown");
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&config_path).unwrap()).unwrap();
    for key in ["analytics_enabled", "telemetry_id", "future_client"] {
        assert_eq!(
            saved[key], stored[key],
            "preserve {key} across client saves"
        );
    }

    assert!(
        config_path.is_file(),
        "the exact sidecar must persist only inside the isolated config root"
    );
    }).await;
}
