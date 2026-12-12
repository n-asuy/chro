use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use backend_client::{ProjectId, StreamEvent, TaskDraftEventValue, TaskId};

#[derive(Clone, Default)]
struct ServerState {
    connections: Arc<AtomicUsize>,
    project_queries: Arc<Mutex<Vec<String>>>,
}

async fn task_drafts(
    ws: WebSocketUpgrade,
    Query(query): Query<HashMap<String, String>>,
    State(state): State<ServerState>,
) -> impl IntoResponse {
    let connection = state.connections.fetch_add(1, Ordering::SeqCst);
    let project_id = query.get("project_id").cloned().unwrap_or_default();
    state
        .project_queries
        .lock()
        .unwrap()
        .push(project_id.clone());
    ws.on_upgrade(move |mut socket: WebSocket| async move {
        let prompt = if connection == 0 {
            "before reconnect"
        } else {
            "after reconnect"
        };
        let draft_id = if connection == 0 { 12 } else { 13 };
        let frame = serde_json::json!({
            "type": "json_patch",
            "payload": [{
                "op": "replace",
                "path": "/task_drafts",
                "value": {
                    "draft": {
                        "id": uuid::Uuid::from_u128(draft_id),
                        "task_id": uuid::Uuid::from_u128(11),
                        "retry_task_run_id": null,
                        "draft_type": "follow_up",
                        "prompt": prompt,
                        "image_ids": null,
                        "queued": true,
                        "sending": false,
                        "version": 2,
                        "variant": null,
                        "created_at": "2026-08-01T00:00:00Z",
                        "updated_at": "2026-08-02T00:00:00Z",
                        "project_id": project_id,
                    }
                }
            }]
        });
        socket.send(Message::Text(frame.to_string())).await.unwrap();
        if connection > 0 {
            while socket.recv().await.is_some() {}
        }
    })
}

async fn recv(
    events: &mut backend_api::rt::sync::mpsc::UnboundedReceiver<StreamEvent>,
) -> StreamEvent {
    tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("task draft event within deadline")
        .expect("task draft stream alive")
}

#[tokio::test]
async fn project_scoped_task_drafts_reconnect_with_a_fresh_typed_snapshot() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let state = ServerState::default();
            let router = Router::new()
                .route("/streams/task-drafts", get(task_drafts))
                .with_state(state.clone());
            let (address, _server) = super::support::serve(router).await;

            let project_id = ProjectId::from_uuid(uuid::Uuid::from_u128(10));
            let task_id = TaskId::from_uuid(uuid::Uuid::from_u128(11));
            let client = backend_client::native_client(address);
            let mut events = client.subscribe_task_drafts(project_id);

            let first = match recv(&mut events).await {
                StreamEvent::Snapshot(document) => document,
                other => panic!("expected initial draft snapshot, got {other:?}"),
            };
            let first = first.collection_as::<TaskDraftEventValue>("task_drafts");
            assert_eq!(first.len(), 1);
            assert_eq!(first[0].project_id, project_id);
            assert_eq!(first[0].draft.task_id, task_id);
            assert_eq!(first[0].draft.prompt.as_deref(), Some("before reconnect"));

            assert!(matches!(
                recv(&mut events).await,
                StreamEvent::Disconnected(_)
            ));
            let reconnected = match recv(&mut events).await {
                StreamEvent::Snapshot(document) => document,
                other => panic!("expected fresh snapshot after reconnect, got {other:?}"),
            };
            let reconnected = reconnected.collection_as::<TaskDraftEventValue>("task_drafts");
            assert_eq!(reconnected.len(), 1);
            assert_eq!(
                reconnected[0].draft.prompt.as_deref(),
                Some("after reconnect")
            );
            assert_eq!(state.connections.load(Ordering::SeqCst), 2);
            assert_eq!(
                state.project_queries.lock().unwrap().as_slice(),
                [project_id.to_string(), project_id.to_string()]
            );
        })
        .await;
}
