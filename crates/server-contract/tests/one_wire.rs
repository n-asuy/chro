//! Ownership regressions: the published DTO must be the type the server uses.
use std::any::TypeId;

#[test]
fn log_entries_have_one_type_identity() {
    assert_eq!(
        TypeId::of::<server_contract::LogEntry>(),
        TypeId::of::<log_types::LogEntry>()
    );
    assert_eq!(
        TypeId::of::<server_contract::UiEventPayload>(),
        TypeId::of::<log_types::UiEventPayload>()
    );
}

#[test]
fn contract_build_is_independent_of_the_server_package() {
    let source = include_str!("../build.rs");
    assert!(!source.contains("../server/Cargo.toml"));
}

#[test]
fn cbase_mutations_preserve_the_expected_revision() {
    let request = serde_json::json!({"filePath":"note.md", "key":"status", "value":"done", "expectedRevision":"sha256:read"});
    let typed: server_contract::SetPropertyRequest =
        serde_json::from_value(request.clone()).unwrap();
    assert_eq!(serde_json::to_value(typed).unwrap(), request);
}

#[test]
fn server_routes_do_not_redeclare_contract_dtos() {
    let contract_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut names = std::collections::HashSet::new();
    for file in std::fs::read_dir(contract_root.join("src")).unwrap() {
        let path = file.unwrap().path();
        if !path.is_file() {
            continue;
        }
        let source = std::fs::read_to_string(path).unwrap();
        for line in source.lines() {
            if let Some(name) = line.trim().strip_prefix("pub struct ") {
                names.insert(name.split([' ', '{', '(']).next().unwrap().to_owned());
            }
        }
    }
    let mut duplicates = Vec::new();
    let mut pending = vec![contract_root.join("../server/src/routes")];
    while let Some(path) = pending.pop() {
        if path.is_dir() {
            pending.extend(
                std::fs::read_dir(path)
                    .unwrap()
                    .map(|entry| entry.unwrap().path()),
            );
            continue;
        }
        if path.extension().is_none_or(|ext| ext != "rs") || path.ends_with("config.rs") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        for line in source.lines() {
            if let Some(rest) = line.trim().strip_prefix("struct ") {
                let name = rest.split([' ', '{', '(']).next().unwrap();
                if names.contains(name) {
                    duplicates.push(format!(
                        "{}: {name}",
                        path.file_name().unwrap().to_string_lossy()
                    ));
                }
            }
        }
    }
    assert!(duplicates.is_empty(), "route-local DTOs: {duplicates:?}");
}

#[test]
fn retired_write_routes_are_not_advertised() {
    for (method, path) in [
        (server_contract::HttpMethod::Post, "/rpc/task-runs"),
        (
            server_contract::HttpMethod::Post,
            "/rpc/task-runs/:id/executions",
        ),
        (
            server_contract::HttpMethod::Patch,
            "/rpc/task-runs/:id/status",
        ),
        (server_contract::HttpMethod::Get, "/rpc/task-runs/:id/logs"),
        (server_contract::HttpMethod::Post, "/rpc/task-runs/:id/logs"),
        (server_contract::HttpMethod::Post, "/rpc/merges"),
    ] {
        assert!(
            server_contract::catalog().route(method, path).is_none(),
            "{path}"
        );
    }
}

#[test]
fn grok_catalog_uses_the_executor_process_boundary() {
    let source = include_str!("../../server/src/routes/rpc/model_catalog.rs");
    assert!(source.contains("spawn_agent("));
    assert!(!source.contains("process::tokio_command("));
}

#[test]
fn feedback_transports_use_the_shared_request_and_endpoint() {
    for source in [
        include_str!("../../backend-client/src/transport.rs"),
        include_str!("../../../apps/web/src/transport.rs"),
    ] {
        assert!(source.contains("FeedbackRequest"));
        assert!(!source.contains("https://api.chro-ai.com/feedback"));
    }
}

#[test]
fn claude_effort_survives_the_contract_boundary() {
    let value = serde_json::json!({"effort":"high"});
    let config: server_contract::ClaudeCode = serde_json::from_value(value).unwrap();
    assert_eq!(serde_json::to_value(config).unwrap()["effort"], "high");
}

#[test]
fn admission_requires_the_current_revision_and_capabilities() {
    let mut health = server_contract::HealthResponse::current();
    assert!(health.supports_current_contract());
    health.capabilities.push("future-feature".into());
    assert!(health.supports_current_contract());
    health.capabilities.clear();
    assert!(!health.supports_current_contract());
    let legacy: server_contract::HealthResponse =
        serde_json::from_str(r#"{"status":"ok"}"#).unwrap();
    assert!(!legacy.supports_current_contract());
    let mut mismatch = server_contract::HealthResponse::current();
    mismatch.contract_revision = Some("future-incompatible-revision".into());
    assert!(!mismatch.supports_current_contract());
}

#[test]
fn appearance_keeps_nullable_accent_and_future_fields() {
    let value = serde_json::json!({"theme":"dark", "accent":null, "future_style":{"density":2}});
    let appearance: server_contract::AppearanceConfig =
        serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(appearance).unwrap(), value);
}

#[test]
fn future_claude_effort_is_retained() {
    let config: server_contract::ClaudeCode =
        serde_json::from_str(r#"{"effort":"future-effort"}"#).unwrap();
    assert_eq!(
        serde_json::to_value(config).unwrap()["effort"],
        "future-effort"
    );
}

#[test]
fn future_execution_locations_reach_server_validation_unchanged() {
    let value = serde_json::json!({"prompt":"hello", "execution_location":"future-location"});
    let request: server_contract::SendTaskMessageRequest = serde_json::from_value(value).unwrap();
    assert_eq!(
        request.execution_location.as_deref(),
        Some("future-location")
    );
    assert_eq!(
        serde_json::to_value(request).unwrap()["execution_location"],
        "future-location"
    );
}

#[test]
fn stream_project_queries_keep_server_supported_project_names() {
    let value = serde_json::json!({"project_id":"notes"});
    let query: server_contract::StreamProjectQuery = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(query).unwrap(), value);
}

#[test]
fn retired_cdp_browser_contract_is_not_advertised() {
    use server_contract::{typed_binding, HttpMethod};
    assert!(server_contract::catalog()
        .route(HttpMethod::Get, "/streams/browser")
        .is_none());
    assert!(typed_binding(HttpMethod::Get, "/streams/browser").is_none());
    let realtime = include_str!("../src/realtime.rs");
    let exports = include_str!("../../backend-client/src/lib.rs");
    for name in [
        "BrowserQuery",
        "BrowserInboundFrame",
        "BrowserOutboundFrame",
        "BrowserStream",
        "ScreencastMetadata",
        "PageState",
        "TabInfo",
    ] {
        assert!(!realtime.contains(name), "retired CDP DTO {name}");
        assert!(!exports.contains(name), "retired CDP re-export {name}");
    }
}

#[test]
fn readme_uses_the_installed_speech_capable_build_driver() {
    let readme = include_str!("../../../README.md");
    assert!(!readme.contains("scripts/speech-cross-build.sh"));
    assert!(!readme.contains("speech cross-build wrapper"));
    assert!(readme.contains("opdev ~/.claude/skills/macos-cross/build.sh start test"));
}
