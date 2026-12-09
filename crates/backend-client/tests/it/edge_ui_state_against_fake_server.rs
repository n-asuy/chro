//! Database-scoped edge persistence uses the authenticated UI-state route,
//! including when the server has fields an older client does not yet model.

use axum::{http::HeaderMap, routing::get, Json, Router};
use backend_client::BackendClient;

async fn serve(value: serde_json::Value) -> (String, tokio::task::JoinHandle<()>) {
    let router = Router::new().route(
        "/rpc/ui-state",
        get(move |headers: HeaderMap| async move {
            assert_eq!(headers.get("authorization").unwrap(), "Bearer edge-test");
            Json(value)
        }),
    );
    super::support::serve(router).await
}

#[tokio::test]
async fn database_identity_survives_unknown_envelope_fields() {
    let (url, server) =
        serve(serde_json::json!({"database":"db-stable","ui_state":{},"future":{"v":2}})).await;
    let client = BackendClient::with_bearer_token(url, "edge-test");
    assert_eq!(
        client.get_ui_state_envelope().await.unwrap().database,
        "db-stable"
    );
    server.abort();
}

#[tokio::test]
async fn legacy_server_does_not_invent_a_database_key() {
    let (url, server) = serve(serde_json::json!({"ui_state":{}})).await;
    let client = BackendClient::with_bearer_token(url, "edge-test");
    assert!(client
        .get_ui_state_envelope()
        .await
        .unwrap()
        .database
        .is_empty());
    server.abort();
}
