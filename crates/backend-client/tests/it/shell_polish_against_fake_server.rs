//! Shell removal and storage-limit wire calls against a local fake.

use axum::{
    extract::Path,
    http::HeaderMap,
    routing::{get, post, put},
    Json, Router,
};
use backend_client::TaskId;
use serde_json::{json, Value};

fn authenticated(headers: &HeaderMap) {
    assert_eq!(headers["authorization"], "Bearer shell-test-token");
}

async fn plan(Path(id): Path<TaskId>, headers: HeaderMap) -> Json<Value> {
    authenticated(&headers);
    assert_eq!(id, TaskId::from(uuid::Uuid::from_u128(7)));
    Json(
        json!({ "branch": "task/keep", "worktrees": ["/tmp/task-only"], "uncommitted_files": null, "future_field": true }),
    )
}

async fn usage(headers: HeaderMap) -> Json<Value> {
    authenticated(&headers);
    Json(json!({ "limit_gb": 100, "report": null }))
}

async fn save(headers: HeaderMap, Json(body): Json<Value>) -> Json<Value> {
    authenticated(&headers);
    assert_eq!(body, json!({"limit_gb": 0}));
    Json(json!({ "limit_gb": 0, "report": null }))
}

async fn merge_auto_archive(headers: HeaderMap, Json(body): Json<Value>) -> Json<Value> {
    authenticated(&headers);
    assert_eq!(body, json!({"enabled": true}));
    Json(json!({ "limit_gb": 100, "auto_archive_after_merge": true, "report": null }))
}

#[tokio::test]
async fn shell_calls_use_authenticated_routes_and_preserve_the_wire_payload() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let router = Router::new()
                .route(
                    "/rpc/tasks/:id/cancel",
                    post(|| async { axum::http::StatusCode::NOT_FOUND }),
                )
                .route("/rpc/tasks/:id/delete-plan", get(plan))
                .route("/rpc/developer/archived-worktrees", get(usage).put(save))
                .route("/rpc/developer/merge-auto-archive", put(merge_auto_archive));
            let (address, server) = super::support::serve(router).await;
            let client = backend_client::native_client_with_bearer(address, "shell-test-token");
            let result = client
                .task_delete_plan(TaskId::from(uuid::Uuid::from_u128(7)))
                .await
                .unwrap();
            assert_eq!(result.worktrees, vec!["/tmp/task-only"]);
            assert!(result.uncommitted_files.is_none());
            let loaded = client.archived_worktrees().await.unwrap();
            assert_eq!(loaded.limit_gb, 100);
            assert!(
                !loaded.auto_archive_after_merge,
                "an older server without the setting reads as off"
            );
            assert!(
                client
                    .update_merge_auto_archive(&server_contract::UpdateMergeAutoArchiveRequest {
                        enabled: true
                    })
                    .await
                    .unwrap()
                    .auto_archive_after_merge
            );
            assert_eq!(
                client
                    .update_archived_worktree_limit(
                        &server_contract::UpdateArchivedWorktreeLimitRequest { limit_gb: 0 }
                    )
                    .await
                    .unwrap()
                    .limit_gb,
                0
            );
            // Finishing between confirmation and cancellation must still permit archive.
            client
                .cancel_task(TaskId::from_uuid(uuid::Uuid::from_u128(7)))
                .await
                .unwrap();
            server.abort();
        })
        .await;
}

#[tokio::test]
async fn a_failed_stop_must_not_be_treated_as_an_already_finished_run() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let router = Router::new().route(
                "/rpc/tasks/:id/cancel",
                post(|| async { axum::http::StatusCode::INTERNAL_SERVER_ERROR }),
            );
            let (address, server) = super::support::serve(router).await;
            assert!(backend_client::native_client(address)
                .cancel_task(TaskId::from_uuid(uuid::Uuid::from_u128(7)))
                .await
                .is_err());
            server.abort();
        })
        .await;
}
