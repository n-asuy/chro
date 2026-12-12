use axum::{
    extract::{
        ws::{Message, WebSocketUpgrade},
        State,
    },
    http::HeaderMap,
    response::IntoResponse,
    routing::get,
    Json, Router,
};
use backend_client::{TreeEntryResponse, TreeResponse};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::Duration;

fn authenticated(headers: &HeaderMap) {
    assert_eq!(
        headers.get("authorization").unwrap(),
        "Bearer directory-test"
    );
}
async fn tree(headers: HeaderMap) -> Json<TreeResponse> {
    authenticated(&headers);
    Json(TreeResponse {
        entries: vec![TreeEntryResponse {
            path: "src/main.rs".into(),
            is_file: true,
        }],
        overflowed: false,
    })
}
async fn events(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    State(count): State<Arc<AtomicUsize>>,
) -> impl IntoResponse {
    authenticated(&headers);
    let index = count.fetch_add(1, Ordering::SeqCst);
    ws.on_upgrade(move |mut socket| async move {
        socket.send(Message::Text("updated".into())).await.unwrap();
        if index == 0 {
            return;
        }
        while socket.recv().await.is_some() {}
    })
}
#[tokio::test]
async fn typed_directory_requests_and_reconnecting_tree_events_are_authenticated() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let count = Arc::new(AtomicUsize::new(0));
            let router = Router::new()
                .route("/rpc/projects/:id/tree", get(tree))
                .route("/rpc/projects/:id/tree-events", get(events))
                .with_state(count.clone());
            let (address, server) = super::support::serve(router).await;
            let client = backend_client::native_client_with_bearer(address, "directory-test");
            let project = uuid::Uuid::nil().into();
            assert_eq!(
                client.project_tree(project).await.unwrap().entries[0].path,
                "src/main.rs"
            );
            let mut updates = client.subscribe_project_tree(project);
            for _ in 0..2 {
                assert_eq!(
                    tokio::time::timeout(Duration::from_secs(4), updates.recv())
                        .await
                        .unwrap(),
                    Some(())
                );
            }
            assert_eq!(count.load(Ordering::SeqCst), 2);
            drop(updates);
            server.abort();
        })
        .await;
}
