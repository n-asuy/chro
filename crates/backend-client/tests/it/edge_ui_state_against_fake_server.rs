//! Database-scoped edge persistence uses the authenticated UI-state route,
//! including when the server has fields an older client does not yet model.

use axum::{http::HeaderMap, routing::get, Json, Router};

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
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let (url, server) =
                serve(serde_json::json!({"database":"db-stable","ui_state":{},"future":{"v":2}}))
                    .await;
            let client = backend_client::native_client_with_bearer(url, "edge-test");
            assert_eq!(
                client.get_ui_state_envelope().await.unwrap().database,
                "db-stable"
            );
            server.abort();
        })
        .await;
}

#[tokio::test]
async fn legacy_server_does_not_invent_a_database_key() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let (url, server) = serve(serde_json::json!({"ui_state":{}})).await;
            let client = backend_client::native_client_with_bearer(url, "edge-test");
            assert!(client
                .get_ui_state_envelope()
                .await
                .unwrap()
                .database
                .is_empty());
            server.abort();
        })
        .await;
}
