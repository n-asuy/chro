use axum::{extract::Path, http::StatusCode, routing::post, Json, Router};
use backend_client::TaskId;
use serde_json::{json, Value};
use uuid::Uuid;

#[tokio::test]
async fn icon_changes_use_the_canonical_task_response() {
    tokio::task::LocalSet::new().run_until(async {
        let _driver_runtime = backend_api::test_support::install_tokio();
    let id = TaskId::from_uuid(Uuid::from_u128(42));
    let router = Router::new().route(
        "/rpc/tasks/:id/icon",
        post(
            |Path(id): Path<String>, Json(body): Json<Value>| async move {
                assert_eq!(body, json!({"icon": "rocket"}));
                Json(json!({"task":{"id":id,"icon":"rocket","project_id":Uuid::nil(),"title":"Icons","status":"pending","worktree_deleted":false,"awaiting_input":false,"created_at":"2026-11-24T00:00:00Z","updated_at":"2026-11-24T00:00:00Z","sort_order":0}}))
            },
        ),
    );
    let (address, server) = super::support::serve(router).await;
    let result = backend_client::native_client(address)
        .set_task_icon(id, Some("rocket"))
        .await
        .unwrap();
    assert_eq!(result.id, id);
    assert_eq!(result.icon.as_deref(), Some("rocket"));
    server.abort();
    }).await;
}

#[tokio::test]
async fn rejected_icon_returns_the_server_detail_for_inline_feedback() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let router = Router::new().route(
                "/rpc/tasks/:id/icon",
                post(|| async {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error":"unknown session icon"})),
                    )
                }),
            );
            let (address, server) = super::support::serve(router).await;
            let result = backend_client::native_client(address)
                .set_task_icon(TaskId::from_uuid(Uuid::from_u128(42)), Some("invalid"))
                .await;
            assert!(result.is_err());
            server.abort();
        })
        .await;
}
