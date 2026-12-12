//! The automations client speaks the `/rpc/automations` wire format.
use std::sync::{Arc, Mutex};

use axum::{
    body::Bytes,
    extract::State,
    http::{Method, StatusCode, Uri},
    response::{IntoResponse, Response},
    Json, Router,
};
use backend_client::*;
use serde_json::{json, Value};

const AUTOMATION: &str = "00000000-0000-0000-0000-0000000000a1";

type Seen = Arc<Mutex<Vec<(Method, String, Value)>>>;

fn automation() -> Value {
    json!({
        "id": AUTOMATION,
        "project_id": "00000000-0000-0000-0000-0000000000b1",
        "project_name": "chro",
        "name": "Morning check",
        "prompt": "Check CI",
        "schedule": {"kind": "daily", "time": "09:00"},
        "timezone": "Asia/Tokyo",
        "executor_profile": null,
        "use_worktree": true,
        "reuse_session": true,
        "session_id": null,
        "precheck_command": null,
        "precheck_timeout_secs": 60,
        "notify": "reported",
        "missed_run_grace_minutes": 720,
        "enabled": true,
        "completed": false,
        "next_run_at": "2026-12-01T00:00:00Z",
        "created_at": "2026-11-29T00:00:00Z",
        "updated_at": "2026-11-29T00:00:00Z",
        "last_run": null,
        "unread": false,
        "session_ids": []
    })
}

fn run() -> Value {
    json!({
        "id": "00000000-0000-0000-0000-0000000000c1",
        "automation_id": AUTOMATION,
        "scheduled_for": "2026-11-30T00:00:00Z",
        "started_at": "2026-11-30T00:00:01Z",
        "finished_at": null,
        "trigger": "manual",
        "outcome": "running",
        "session_id": null,
        "task_run_id": null,
        "detail": null,
        "read_at": null
    })
}

async fn route(State(seen): State<Seen>, method: Method, uri: Uri, body: Bytes) -> Response {
    let data: Value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap()
    };
    let path = uri.path().to_owned();
    seen.lock()
        .unwrap()
        .push((method.clone(), path.clone(), data));
    let item = format!("/rpc/automations/{AUTOMATION}");
    let value = match (method, path.as_str()) {
        (Method::GET, "/rpc/automations") => json!({
            "automations": [automation()],
            "quiet_session_ids": ["00000000-0000-0000-0000-0000000000d1"],
            "session_runs": [run()]
        }),
        (Method::POST, "/rpc/automations") | (Method::PATCH, _) => automation(),
        (Method::GET, path) if path == item => json!({"automation": automation(), "runs": [run()]}),
        (Method::DELETE, path) if path == item => return StatusCode::NO_CONTENT.into_response(),
        (Method::POST, path) if path == format!("{item}/run") => run(),
        (Method::POST, path) if path == format!("{item}/read") => automation(),
        (method, path) => panic!("unexpected request: {method} {path}"),
    };
    Json(value).into_response()
}

#[tokio::test]
async fn every_automation_call_uses_the_server_route_and_body() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let seen = Seen::default();
            let (url, server) =
                super::support::serve(Router::new().fallback(route).with_state(seen.clone())).await;
            let client = backend_client::native_client(url);
            let id: AutomationId = AUTOMATION.parse().unwrap();

            let list = client.automations().await.unwrap();
            assert_eq!(list.automations[0].name, "Morning check");
            assert_eq!(list.quiet_session_ids.len(), 1);
            assert_eq!(list.session_runs[0].outcome, AutomationOutcome::Running);

            let request = CreateAutomationRequest {
                missed_run_grace_minutes: None,
                project_id: "00000000-0000-0000-0000-0000000000b1".parse().unwrap(),
                prompt: "Check CI".into(),
                schedule: AutomationSchedule::Daily {
                    time: "09:00".into(),
                },
                timezone: "Asia/Tokyo".into(),
                name: None,
                executor_profile: None,
                use_worktree: Some(true),
                reuse_session: Some(true),
                session_id: None,
                precheck_command: None,
                precheck_timeout_secs: None,
                notify: Some(AutomationNotify::Reported),
                enabled: None,
            };
            assert_eq!(client.create_automation(&request).await.unwrap().id, id);
            let patch = UpdateAutomationRequest {
                enabled: Some(false),
                ..Default::default()
            };
            client.update_automation(id, &patch).await.unwrap();
            assert_eq!(client.automation(id).await.unwrap().runs.len(), 1);
            assert_eq!(
                client.run_automation(id).await.unwrap().trigger,
                AutomationTrigger::Manual
            );
            client.mark_automation_read(id).await.unwrap();
            client.delete_automation(id).await.unwrap();

            let item = format!("/rpc/automations/{AUTOMATION}");
            let seen = seen.lock().unwrap().clone();
            let calls: Vec<_> = seen
                .iter()
                .map(|(method, path, _)| (method.as_str().to_owned(), path.clone()))
                .collect();
            assert_eq!(
                calls,
                vec![
                    ("GET".into(), "/rpc/automations".into()),
                    ("POST".into(), "/rpc/automations".into()),
                    ("PATCH".into(), item.clone()),
                    ("GET".into(), item.clone()),
                    ("POST".into(), format!("{item}/run")),
                    ("POST".into(), format!("{item}/read")),
                    ("DELETE".into(), item),
                ]
            );
            assert_eq!(
                seen[1].2["schedule"],
                json!({"kind": "daily", "time": "09:00"})
            );
            assert_eq!(seen[2].2, json!({"enabled": false}));
            server.abort();
        })
        .await;
}

#[tokio::test]
async fn a_rejected_change_reports_the_server_reason() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            async fn reject() -> Response {
                (
                    StatusCode::BAD_REQUEST,
                    "Bad request: interval must be at least 5 minutes",
                )
                    .into_response()
            }
            let (url, server) = super::support::serve(Router::new().fallback(reject)).await;
            let client = backend_client::native_client(url);
            let error = client
                .update_automation(
                    AUTOMATION.parse().unwrap(),
                    &UpdateAutomationRequest::default(),
                )
                .await
                .unwrap_err();
            assert!(
                format!("{error:#}").contains("interval must be at least 5 minutes"),
                "{error:#}"
            );
            server.abort();
        })
        .await;
}
