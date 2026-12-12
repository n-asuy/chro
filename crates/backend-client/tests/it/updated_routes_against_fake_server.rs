//! Exercise the added settings and cloud protocols without real accounts.
use axum::{
    body::Bytes,
    extract::Query,
    http::{HeaderMap, Method, Uri},
    response::{IntoResponse, Response},
    Json, Router,
};
use backend_client::*;
use serde_json::{json, Value};
use std::collections::HashMap;

async fn route(
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    assert_eq!(headers.get("authorization").unwrap(), "Bearer fake-token");
    let path = uri.path();
    if path.starts_with("/rpc/remote-hosts/turns/00000000-0000-0000-0000-000000000004") {
        return (
            axum::http::StatusCode::NOT_FOUND,
            Json(json!({"error":"not found"})),
        )
            .into_response();
    }
    if method == Method::DELETE && path.ends_with("00000000-0000-0000-0000-000000000001") {
        return (axum::http::StatusCode::NOT_FOUND, Json(json!({"error":{"code":"device_not_found", "message":"This phone is no longer paired"}}))).into_response();
    }
    let data: Value = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&body).unwrap()
    };
    let value = match path {
        "/rpc/mobile/interfaces" => {
            json!({"addresses":[{"address":"100.64.0.1", "kind":"future-network", "label":"test"}]})
        }
        "/rpc/mobile/address-preference" => {
            if method == Method::PUT {
                assert_eq!(data["selectedCustomAddress"], "my-machine");
                data
            } else {
                json!({"customAddresses":[],"selectedCustomAddress":null})
            }
        }
        "/rpc/mobile/pairing-offer" => {
            assert_eq!(data, json!({"address":"my-machine", "rotate":true}));
            json!({"pairingUrl":"chro://pair", "qrSvg":"<svg/>", "endpoint":"ws://my-machine:6001", "expiresAt":42})
        }
        "/rpc/mobile/devices" => {
            json!({"devices":[{"id":"00000000-0000-0000-0000-000000000000", "name":"phone", "pairedAt":1}]})
        }
        "/rpc/executor/launch-settings" => {
            if method == Method::PUT {
                assert_eq!(data["executor"], "GROK");
                assert_eq!(data["args"], "--verbose");
            }
            json!({"launch_args":{"GROK":"--verbose"}, "question_tool_agents":["CLAUDE_CODE"], "question_tool_disabled":[]})
        }
        "/rpc/executor/question-tool" => {
            if method == Method::PUT {
                assert_eq!(data, json!({"executor":"CODEX", "enabled":false}));
            }
            json!({"question_tool_agents":["CODEX"], "question_tool_disabled":["CODEX"]})
        }
        "/rpc/developer/archived-worktrees" => {
            json!({"limit_gb": if method == Method::PUT { data["limit_gb"].clone() } else {json!(100)}, "report":null})
        }
        "/rpc/cloud/status" => {
            json!({"configured":true, "signed_in":false, "error":{"code":"future_error", "message":"retry"}})
        }
        "/rpc/session-list" => {
            assert_eq!(query["q"], "a & b");
            assert_eq!(query["archived"], "true");
            assert_eq!(query["sort"], "name-asc");
            json!({"sessions":[], "total":17})
        }
        _ if path.ends_with("/delete-plan") => {
            json!({"branch":"feature", "worktrees":["/tmp/session"], "uncommitted_files":null})
        }
        _ if path.ends_with("/agent-sign-in") => {
            json!({"agents":[{"agent":"claude", "signed_in":false, "flow":{"phase":"future_phase", "prompt":null, "error":null}}]})
        }
        _ if path.ends_with("/code")
            || path.ends_with("/start") && path.contains("agent-sign-in") =>
        {
            if path.ends_with("/code") {
                assert_eq!(data["code"], "example-code");
            }
            json!({"flow":{"phase":"waiting", "prompt":{"url":"https://example.test/login", "user_code":"ABCD", "needs_code":true}, "error":null}})
        }
        _ if path.ends_with("/waiting-result/resolution") => {
            assert_eq!(
                data,
                json!({"task_run_id":"00000000-0000-0000-0000-000000000003", "choice":"replace"})
            );
            json!({"outcome":"merged", "conflicts":["a.txt", "b.txt"]})
        }
        "/rpc/cloud/sessions/00000000-0000-0000-0000-000000000000/waiting-result" => {
            json!({"task_run_id":"00000000-0000-0000-0000-000000000003",
                "task_id":"00000000-0000-0000-0000-000000000000", "snapshot":"[]",
                "result":"[]", "outcome":"future_outcome", "conflicts":null,
                "created_at":"2026-11-29T00:00:00Z", "updated_at":"2026-11-29T00:00:00Z"})
        }
        _ if path.ends_with("/waiting-result") => Value::Null,
        _ if path.ends_with("/location") => {
            assert_eq!(method, Method::POST);
            assert_eq!(data, json!({"location":"cloud"}));
            data
        }
        _ if path.ends_with("/screen") => json!({"url":"https://example.test/screen"}),
        _ if path.ends_with("/snapshot") => {
            assert_eq!(query["cursor"], "5");
            json!({"status":"completed", "logs":[], "log_cursor":9, "settled":true, "approvals":[]})
        }
        _ if path.ends_with("/diff") => {
            json!({"entry":{"type":"json_patch", "payload":[]}, "settled":false})
        }
        "/rpc/cloud/repositories/00000000-0000-0000-0000-000000000000/start" => {
            assert_eq!(
                data,
                json!({
                    "prompt": "test",
                    "executor_profile_id": {"executor": "CODEX"},
                    "resume_session_id": null,
                    "snapshot": "refs/chro/sessions/00000000-0000-0000-0000-000000000000/snapshot/00000000-0000-0000-0000-000000000003",
                })
            );
            json!({"run_id":"00000000-0000-0000-0000-000000000000"})
        }
        _ if path.contains("/cloud/sessions/") && method == Method::GET => {
            json!({"location":"host:00000000-0000-0000-0000-000000000009"})
        }
        "/rpc/remote-hosts" if method == Method::GET => {
            json!([{"id":"00000000-0000-0000-0000-000000000009", "name":"ops-box",
                "base_url":"http://100.64.0.2:8642", "protocol":"hermes_api",
                "enabled":true, "status":"offline"}])
        }
        "/rpc/remote-hosts" => {
            assert_eq!(method, Method::POST);
            assert_eq!(
                data,
                json!({"name":"ops-box", "base_url":"http://100.64.0.2:8642", "key":"test-key"})
            );
            json!({"id":"00000000-0000-0000-0000-000000000009", "name":"ops-box",
                "base_url":"http://100.64.0.2:8642", "protocol":"hermes_api",
                "enabled":true, "status":"connected"})
        }
        "/rpc/remote-hosts/00000000-0000-0000-0000-000000000009" if method == Method::PATCH => {
            assert_eq!(data, json!({"enabled":false}));
            json!({"id":"00000000-0000-0000-0000-000000000009", "name":"ops-box",
                "base_url":"http://100.64.0.2:8642", "protocol":"hermes_api",
                "enabled":false, "status":"connected"})
        }
        "/rpc/remote-hosts/turns/00000000-0000-0000-0000-000000000003" => {
            assert_eq!(method, Method::GET);
            json!({"connected": false, "disconnected_since": "2026-12-05T00:00:00Z"})
        }
        "/rpc/remote-hosts/turns/00000000-0000-0000-0000-000000000003/reconnect" => {
            assert_eq!(method, Method::POST);
            json!({})
        }
        "/rpc/remote-hosts/00000000-0000-0000-0000-000000000009/check" => {
            assert_eq!(method, Method::POST);
            json!({"status":"needs_auth"})
        }
        _ if method == Method::DELETE
            || path.ends_with("/cancel")
            || path.ends_with("/login")
            || path.ends_with("/logout") =>
        {
            json!({})
        }
        _ => panic!("unexpected request: {method} {uri}"),
    };
    Json(value).into_response()
}

async fn client() -> (backend_client::BackendClient, tokio::task::JoinHandle<()>) {
    let (url, server) = super::support::serve(Router::new().fallback(route)).await;
    (
        backend_client::native_client_with_bearer(url, "fake-token"),
        server,
    )
}

#[tokio::test]
async fn settings_pairing_and_session_queries_use_the_server_wire_format() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let (client, server) = client().await;
            assert_eq!(
                client.mobile_interfaces().await.unwrap().addresses[0].kind,
                "future-network"
            );
            assert!(client
                .mobile_address_preference()
                .await
                .unwrap()
                .custom_addresses
                .is_empty());
            let preference = MobileAddressPreference {
                custom_addresses: vec!["my-machine".into()],
                selected_custom_address: Some("my-machine".into()),
            };
            assert_eq!(
                client
                    .update_mobile_address_preference(&preference)
                    .await
                    .unwrap(),
                preference
            );
            let offer = client
                .mobile_pairing_offer(&PairingOfferRequest {
                    address: Some("my-machine".into()),
                    rotate: true,
                })
                .await
                .unwrap();
            assert_eq!(offer.endpoint, "ws://my-machine:6001");
            assert_eq!(
                client.mobile_devices().await.unwrap().devices[0].last_seen_at,
                None
            );
            client
                .revoke_mobile_device(uuid::Uuid::nil())
                .await
                .unwrap();
            assert_eq!(
                client.agent_launch_settings().await.unwrap().launch_args["GROK"],
                "--verbose"
            );
            client
                .update_agent_launch_settings(&UpdateAgentLaunchSettingsRequest {
                    executor: BaseCodingAgent::Grok,
                    args: Some("--verbose".into()),
                    question_tool: None,
                })
                .await
                .unwrap();
            assert_eq!(
                client.question_tool().await.unwrap().question_tool_disabled,
                vec!["CODEX"]
            );
            client
                .update_question_tool(&UpdateQuestionToolRequest {
                    executor: BaseCodingAgent::Codex,
                    enabled: false,
                })
                .await
                .unwrap();
            assert_eq!(client.archived_worktrees().await.unwrap().limit_gb, 100);
            assert_eq!(
                client
                    .update_archived_worktree_limit(&UpdateArchivedWorktreeLimitRequest {
                        limit_gb: 0
                    })
                    .await
                    .unwrap()
                    .limit_gb,
                0
            );
            let query = SessionListQuery {
                archived: true,
                q: Some("a & b".into()),
                sort: "name-asc".into(),
                ..Default::default()
            };
            assert_eq!(client.session_list(&query).await.unwrap().total, 17);
            assert_eq!(
                client
                    .task_delete_plan(TaskId::from_uuid(uuid::Uuid::nil()))
                    .await
                    .unwrap()
                    .uncommitted_files,
                None
            );
            server.abort();
        })
        .await;
}

#[tokio::test]
async fn cloud_and_sign_in_calls_support_local_fakes() {
    tokio::task::LocalSet::new().run_until(async {
        let _driver_runtime = backend_api::test_support::install_tokio();
    let (client, server) = client().await;
    let task = TaskId::from_uuid(uuid::Uuid::nil());
    let run = RunId::from_uuid(uuid::Uuid::nil());
    assert_eq!(
        client.cloud_status().await.unwrap().error.unwrap()["code"],
        "future_error"
    );
    client.cloud_login().await.unwrap();
    client.cloud_cancel().await.unwrap();
    client.cloud_logout().await.unwrap();
    assert_eq!(
        client.cloud_session(task).await.unwrap().location,
        ExecutionLocation::RemoteHost(RemoteHostId::from_uuid(uuid::Uuid::from_u128(9)))
    );
    assert_eq!(
        client.cloud_screen(task).await.unwrap().url,
        "https://example.test/screen"
    );
    assert_eq!(
        client.agent_sign_in_status().await.unwrap().agents[0]
            .flow
            .as_ref()
            .unwrap()
            .phase,
        "future_phase"
    );
    assert_eq!(
        client
            .cloud_agent_sign_in_status(task)
            .await
            .unwrap()
            .agents
            .len(),
        1
    );
    assert!(
        client
            .agent_sign_in_start("claude")
            .await
            .unwrap()
            .flow
            .prompt
            .unwrap()
            .needs_code
    );
    client
        .agent_sign_in_code("claude", "example-code")
        .await
        .unwrap();
    client.agent_sign_in_cancel("claude").await.unwrap();
    client
        .cloud_agent_sign_in_start(task, "codex")
        .await
        .unwrap();
    client
        .cloud_agent_sign_in_code(task, "codex", "example-code")
        .await
        .unwrap();
    client
        .cloud_agent_sign_in_cancel(task, "codex")
        .await
        .unwrap();
    // A turn starts from the state the session's computer pushed, on the
    // session's own repository.
    let start = CloudStartRequest {
        prompt: "test".into(),
        executor_profile_id: ExecutorProfileId {
            executor: BaseCodingAgent::Codex,
            variant: None,
            model: None,
            reasoning_effort: None,
            speed: None,
        },
        resume_session_id: None,
        snapshot: "refs/chro/sessions/00000000-0000-0000-0000-000000000000/snapshot/00000000-0000-0000-0000-000000000003".into(),
    };
    assert_eq!(
        client.start_cloud_turn(task, &start).await.unwrap().run_id,
        run
    );
    assert_eq!(
        client.cloud_run_snapshot(run, 5).await.unwrap().log_cursor,
        9
    );
    assert!(!client.cloud_run_diff(run).await.unwrap().settled);
    server.abort();
    }).await;
}

#[tokio::test]
async fn cloud_workstate_transfer_calls_use_the_session_routes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let (client, server) = client().await;
            let task = TaskId::from_uuid(uuid::Uuid::nil());
            let run = RunId::from_uuid(uuid::Uuid::from_u128(3));
            let waiting = client.cloud_waiting_result(task).await.unwrap().unwrap();
            assert_eq!(waiting.task_run_id, run);
            assert_eq!(waiting.outcome, "future_outcome");
            assert_eq!(
                client
                    .cloud_waiting_result(TaskId::from_uuid(uuid::Uuid::from_u128(2)))
                    .await
                    .unwrap(),
                None
            );
            let resolution = client
                .resolve_cloud_result(task, run, CloudResultChoice::Replace)
                .await
                .unwrap();
            assert_eq!(resolution.outcome, "merged");
            assert_eq!(resolution.conflicts, ["a.txt", "b.txt"]);
            client
                .move_cloud_session(task, ExecutionLocation::Cloud)
                .await
                .unwrap();
            assert_eq!(
                serde_json::to_value(CloudResultChoice::ALL).unwrap(),
                json!(["merge", "replace", "keep"])
            );
            assert_eq!(
                serde_json::to_value(ExecutionLocation::default()).unwrap(),
                json!("computer")
            );
            server.abort();
        })
        .await;
}

#[tokio::test]
async fn remote_host_calls_use_the_remote_host_routes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let (client, server) = client().await;
            let id = RemoteHostId::from_uuid(uuid::Uuid::from_u128(9));
            let hosts = client.remote_hosts().await.unwrap();
            assert_eq!(hosts.len(), 1);
            assert_eq!(hosts[0].id, id);
            assert_eq!(hosts[0].status, RemoteHostStatus::Offline);
            let added = client
                .add_remote_host(&AddRemoteHost {
                    name: "ops-box".into(),
                    base_url: "http://100.64.0.2:8642".into(),
                    key: "test-key".into(),
                })
                .await
                .unwrap();
            assert_eq!(added.status, RemoteHostStatus::Connected);
            assert_eq!(added.protocol, RemoteHostProtocol::HermesApi);
            let updated = client
                .update_remote_host(
                    id,
                    &UpdateRemoteHost {
                        enabled: Some(false),
                        ..UpdateRemoteHost::default()
                    },
                )
                .await
                .unwrap();
            assert!(!updated.enabled);
            assert_eq!(
                client.check_remote_host(id).await.unwrap(),
                RemoteHostStatus::NeedsAuth
            );
            client.remove_remote_host(id).await.unwrap();
            let run = RunId::from_uuid(uuid::Uuid::from_u128(3));
            let connection = client.remote_turn_connection(run).await.unwrap().unwrap();
            assert!(!connection.connected);
            assert!(connection.disconnected_since.is_some());
            assert!(client.reconnect_remote_turn(run).await.unwrap());
            // A run that is no longer a running turn on a host answers 404: it ended.
            let ended = RunId::from_uuid(uuid::Uuid::from_u128(4));
            assert_eq!(client.remote_turn_connection(ended).await.unwrap(), None);
            assert!(!client.reconnect_remote_turn(ended).await.unwrap());
            server.abort();
        })
        .await;
}

#[tokio::test]
async fn mobile_errors_include_the_server_message() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let (client, server) = client().await;
            let error = client
                .revoke_mobile_device(uuid::Uuid::from_u128(1))
                .await
                .unwrap_err();
            assert!(error.to_string().contains("This phone is no longer paired"));
            assert!(!error.to_string().contains("{\"error\""));
            server.abort();
        })
        .await;
}
