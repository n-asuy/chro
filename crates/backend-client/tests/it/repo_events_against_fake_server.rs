use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use backend_client::{GitScope, GitStateKind, ProjectId, RepoEventPayload, RepoEventStreamEvent};

#[derive(Clone, Default)]
struct ServerState {
    connections: Arc<AtomicUsize>,
    paths: Arc<Mutex<Vec<String>>>,
}

async fn repo_events(
    ws: WebSocketUpgrade,
    Path(project_id): Path<String>,
    State(state): State<ServerState>,
) -> impl IntoResponse {
    let index = state.connections.fetch_add(1, Ordering::SeqCst);
    state.paths.lock().unwrap().push(project_id);
    ws.on_upgrade(move |mut socket: WebSocket| async move {
        if index == 0 {
            socket
                .send(Message::Text(
                    r#"{"type":"repo_event","payload":{"channel":"files","paths":["src/lib.rs"]}}"#
                        .into(),
                ))
                .await
                .unwrap();
            socket
                .send(Message::Text("not-json".into()))
                .await
                .unwrap();
            // Dropping without a normal close exercises reconnect recovery.
        } else {
            socket
                .send(Message::Text(
                    r#"{"type":"repo_event","payload":{"channel":"git","kinds":["headMoved","indexChanged"]}}"#
                        .into(),
                ))
                .await
                .unwrap();
            // Keep the reconnected stream alive until its subscriber drops.
            while socket.recv().await.is_some() {}
        }
    })
}

async fn recv(
    rx: &mut backend_api::rt::sync::mpsc::UnboundedReceiver<RepoEventStreamEvent>,
) -> RepoEventStreamEvent {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("repository event within deadline")
        .expect("repository stream alive")
}

#[tokio::test]
async fn typed_project_stream_decodes_frames_and_marks_reconnect() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let state = ServerState::default();
            let router = Router::new()
                .route(
                    "/streams/projects/:project_id/repo-events",
                    get(repo_events),
                )
                .with_state(state.clone());
            let (addr, _server) = super::support::serve(router).await;

            let project_id = ProjectId::from_uuid(
                uuid::Uuid::parse_str("11111111-1111-1111-1111-111111111111").unwrap(),
            );
            let client = backend_client::native_client(addr);
            let mut events = client.subscribe_repo_events(GitScope::Project(project_id));

            assert_eq!(
                recv(&mut events).await,
                RepoEventStreamEvent::Connected { reconnected: false }
            );
            assert_eq!(
                recv(&mut events).await,
                RepoEventStreamEvent::Event(RepoEventPayload::Files {
                    paths: Some(vec!["src/lib.rs".into()])
                })
            );
            assert!(matches!(
                recv(&mut events).await,
                RepoEventStreamEvent::Disconnected(_)
            ));
            assert_eq!(
                recv(&mut events).await,
                RepoEventStreamEvent::Connected { reconnected: true }
            );
            assert_eq!(
                recv(&mut events).await,
                RepoEventStreamEvent::Event(RepoEventPayload::Git {
                    kinds: vec![GitStateKind::HeadMoved, GitStateKind::IndexChanged],
                    refs: None,
                })
            );

            assert_eq!(state.connections.load(Ordering::SeqCst), 2);
            assert_eq!(
                state.paths.lock().unwrap().as_slice(),
                [
                    "11111111-1111-1111-1111-111111111111",
                    "11111111-1111-1111-1111-111111111111"
                ]
            );
        })
        .await;
}
