//! The subscription state machine against an in-process fake WebSocket
//! server: snapshot/update classification (including a non-patch preamble),
//! reconnect after a server-side close, and terminal `finished` handling.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;

use super::support::subscribe;
use backend_client::{StreamEvent, StreamFrame};

const PATCH_ONE: &str = r#"{"type":"json_patch","payload":[{"op":"replace","path":"/tasks","value":{"a":{"id":"a","title":"first"}}}]}"#;
const PATCH_TWO: &str = r#"{"type":"json_patch","payload":[{"op":"add","path":"/tasks/b","value":{"id":"b","title":"second"}}]}"#;
const PREAMBLE: &str = r#"{"type":"session_id","payload":"abc"}"#;
const FINISHED: &str = r#"{"type":"finished"}"#;

/// Serve one WS route; each connection replays the script for its connection
/// index (so reconnects can observe different behavior).
async fn serve_script(scripts: Vec<Vec<&'static str>>) -> (String, Arc<tokio::sync::Notify>) {
    #[derive(Clone)]
    struct ScriptState {
        connections: Arc<AtomicUsize>,
        scripts: Arc<Vec<Vec<&'static str>>>,
        release: Arc<tokio::sync::Notify>,
    }

    async fn handler(ws: WebSocketUpgrade, State(state): State<ScriptState>) -> impl IntoResponse {
        let index = state.connections.fetch_add(1, Ordering::SeqCst);
        ws.on_upgrade(move |mut socket: WebSocket| async move {
            let empty = Vec::new();
            let script = state.scripts.get(index).unwrap_or(&empty);
            for frame in script {
                if *frame == PATCH_TWO {
                    state.release.notified().await;
                }
                if socket.send(Message::Text((*frame).into())).await.is_err() {
                    return;
                }
            }
            // Close by dropping the socket after the script.
        })
    }

    let release = Arc::new(tokio::sync::Notify::new());
    let state = ScriptState {
        connections: Arc::new(AtomicUsize::new(0)),
        scripts: Arc::new(scripts),
        release: release.clone(),
    };
    let router = Router::new()
        .route("/stream", get(handler))
        .with_state(state);
    let (addr, _server) = super::support::serve(router).await;
    (addr, release)
}

async fn recv(rx: &mut backend_api::rt::sync::mpsc::UnboundedReceiver<StreamEvent>) -> StreamEvent {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("event within deadline")
        .expect("stream alive")
}

fn seed() -> serde_json::Value {
    serde_json::json!({ "tasks": {} })
}

#[tokio::test]
async fn preamble_does_not_demote_first_patch_to_update() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            // Regression: a non-patch frame before the first patch must not steal the
            // Snapshot classification.
            let (base, release) = serve_script(vec![vec![PREAMBLE, PATCH_ONE, PATCH_TWO]]).await;
            let mut rx = subscribe(&base, "/stream", seed());

            match recv(&mut rx).await {
                StreamEvent::Frame(StreamFrame::SessionId(id)) => assert_eq!(id, "abc"),
                other => panic!("expected session id frame, got {other:?}"),
            }
            match recv(&mut rx).await {
                StreamEvent::Snapshot(doc) => assert_eq!(doc.collection("tasks").len(), 1),
                other => panic!("expected Snapshot for first patch, got {other:?}"),
            }
            release.notify_one();
            match recv(&mut rx).await {
                StreamEvent::Update(doc) => assert_eq!(doc.collection("tasks").len(), 2),
                other => panic!("expected Update for second patch, got {other:?}"),
            }
        })
        .await;
}

#[tokio::test]
async fn reconnect_after_close_restarts_with_a_fresh_snapshot() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            // First connection delivers one patch then closes; the second connection
            // re-sends a (different) snapshot. The subscriber must see Disconnected
            // and then a fresh Snapshot, not an Update layered on stale state.
            let (base, release) =
                serve_script(vec![vec![PATCH_ONE], vec![PATCH_ONE, PATCH_TWO]]).await;
            let mut rx = subscribe(&base, "/stream", seed());

            assert!(matches!(recv(&mut rx).await, StreamEvent::Snapshot(_)));
            assert!(matches!(recv(&mut rx).await, StreamEvent::Disconnected(_)));
            match recv(&mut rx).await {
                StreamEvent::Snapshot(doc) => assert_eq!(doc.collection("tasks").len(), 1),
                other => panic!("expected fresh Snapshot after reconnect, got {other:?}"),
            }
            release.notify_one();
            assert!(matches!(recv(&mut rx).await, StreamEvent::Update(_)));
        })
        .await;
}

#[tokio::test]
async fn finished_frame_terminates_the_subscription() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let (base, _release) = serve_script(vec![vec![PATCH_ONE, FINISHED]]).await;
            let mut rx = subscribe(&base, "/stream", seed());

            assert!(matches!(recv(&mut rx).await, StreamEvent::Snapshot(_)));
            assert!(matches!(recv(&mut rx).await, StreamEvent::Finished));
            // Terminal: the channel closes instead of reconnecting.
            let end = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .expect("channel should close promptly");
            assert!(end.is_none(), "no events after Finished");
        })
        .await;
}

#[tokio::test]
async fn normal_close_is_an_authoritative_empty_replay() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            async fn handler(ws: WebSocketUpgrade) -> impl IntoResponse {
                ws.on_upgrade(|mut socket| async move {
                    socket
                        .send(Message::Close(Some(axum::extract::ws::CloseFrame {
                            code: 1000,
                            reason: "complete".into(),
                        })))
                        .await
                        .unwrap();
                })
            }
            let (addr, _server) =
                super::support::serve(Router::new().route("/stream", get(handler))).await;
            let mut rx = subscribe(&addr, "/stream", seed());
            assert!(matches!(recv(&mut rx).await, StreamEvent::Finished));
            assert!(rx.recv().await.is_none());
        })
        .await;
}
