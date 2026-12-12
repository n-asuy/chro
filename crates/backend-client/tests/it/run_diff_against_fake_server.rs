use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use backend_client::{run_diffs_from_document, RunId, StreamEvent};

type SeenRequests = Vec<(String, HashMap<String, String>)>;

#[derive(Clone, Default)]
struct Seen(Arc<Mutex<SeenRequests>>, Arc<tokio::sync::Notify>);

async fn diff_stream(
    ws: WebSocketUpgrade,
    Path(run_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    State(seen): State<Seen>,
) -> impl IntoResponse {
    seen.0.lock().unwrap().push((run_id, query));
    ws.on_upgrade(move |mut socket: WebSocket| async move {
        let first = r#"{"type":"json_patch","payload":[{"op":"add","path":"/diffs/src~1lib.rs","value":{"type":"DIFF","content":{"change":"modified","old_path":"src/lib.rs","new_path":"src/lib.rs","old_content":"old\n","new_content":"new\n","content_omitted":false,"additions":1,"deletions":1,"is_binary":false}}}]}"#;
        let second = r#"{"type":"json_patch","payload":[{"op":"add","path":"/diffs/README.md","value":{"change":"added","old_path":null,"new_path":"README.md","old_content":null,"new_content":"hello\n","content_omitted":false,"additions":1,"deletions":0,"is_binary":false}}]}"#;
        socket.send(Message::Text(first.into())).await.unwrap();
        seen.1.notified().await;
        socket.send(Message::Text(second.into())).await.unwrap();
        while socket.recv().await.is_some() {}
    })
}

async fn recv(rx: &mut backend_api::rt::sync::mpsc::UnboundedReceiver<StreamEvent>) -> StreamEvent {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("diff event within deadline")
        .expect("diff stream alive")
}

#[tokio::test]
async fn typed_run_diff_uses_exact_query_and_projects_incremental_entries() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let seen = Seen::default();
            let router = Router::new()
                .route("/rpc/task-runs/:run_id/diff", get(diff_stream))
                .with_state(seen.clone());
            let (addr, _server) = super::support::serve(router).await;

            let run_id = RunId::from_uuid(
                uuid::Uuid::parse_str("22222222-2222-2222-2222-222222222222").unwrap(),
            );
            let client = backend_client::native_client(addr);
            let mut stream = client.subscribe_run_diff(run_id, Some(true));

            let first = match recv(&mut stream).await {
                StreamEvent::Snapshot(document) => run_diffs_from_document(&document),
                other => panic!("expected first diff snapshot, got {other:?}"),
            };
            assert_eq!(first.len(), 1);
            assert_eq!(first[0].path, "src/lib.rs");
            // Send the next patch only after observing the initial snapshot.
            // The live client may batch frames already waiting together.
            seen.1.notify_one();

            let second = match recv(&mut stream).await {
                StreamEvent::Update(document) => run_diffs_from_document(&document),
                other => panic!("expected incremental diff update, got {other:?}"),
            };
            assert_eq!(
                second
                    .iter()
                    .map(|entry| entry.path.as_str())
                    .collect::<Vec<_>>(),
                vec!["README.md", "src/lib.rs"]
            );

            let seen = seen.0.lock().unwrap();
            assert_eq!(seen[0].0, "22222222-2222-2222-2222-222222222222");
            assert_eq!(
                seen[0].1.get("stats_only").map(String::as_str),
                Some("true")
            );
        })
        .await;
}

#[tokio::test]
async fn scoped_stats_and_full_streams_send_the_requested_scope() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let seen = Seen::default();
            let router = Router::new()
                .route("/rpc/task-runs/:run_id/diff", get(diff_stream))
                .with_state(seen.clone());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            let client = backend_client::native_client(format!("http://{addr}"));
            let run = RunId::from_uuid(uuid::Uuid::new_v4());
            for scope in [
                server_contract::DiffScope::Session,
                server_contract::DiffScope::Branch,
            ] {
                for stats in [None, Some(true)] {
                    let mut stream = client.subscribe_run_diff_scoped(run, stats, Some(scope));
                    let _ = recv(&mut stream).await;
                }
            }
            let seen = seen.0.lock().unwrap();
            assert_eq!(seen.len(), 4);
            for (index, scope) in ["session", "session", "branch", "branch"]
                .iter()
                .enumerate()
            {
                assert_eq!(seen[index].1.get("scope").map(String::as_str), Some(*scope));
            }
            assert_eq!(seen[0].1.get("stats_only"), None);
            assert_eq!(
                seen[1].1.get("stats_only").map(String::as_str),
                Some("true")
            );
        })
        .await;
}
