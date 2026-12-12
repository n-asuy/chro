use std::sync::{Arc, Mutex};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{delete, get, patch, post};
use axum::Router;
use backend_client::{SendTaskMessageRequest, SessionQueueItem, StreamEvent, TaskId};
use uuid::Uuid;

const TASK_ID: &str = "00000000-0000-0000-0000-00000000002a";
const ITEM_ID: &str = "00000000-0000-0000-0000-00000000002b";

type Calls = Arc<Mutex<Vec<(String, String)>>>;
type Bodies = Arc<Mutex<Vec<(String, String, String)>>>;

async fn queue_stream(ws: WebSocketUpgrade) -> impl IntoResponse {
    ws.on_upgrade(|mut socket: WebSocket| async move {
        let patch = serde_json::json!({
            "type": "json_patch",
            "payload": [{
                "op": "replace",
                "path": "/session_queue",
                "value": { ITEM_ID: {
                    "id": ITEM_ID,
                    "task_id": TASK_ID,
                    "prompt": "Also cover logout",
                    "seq": 1,
                    "created_at": "2026-10-25T01:00:00Z"
                }}
            }]
        });
        let _ = socket.send(Message::Text(patch.to_string())).await;
        // Hold the socket open; the test ends with the runtime.
        std::future::pending::<()>().await;
    })
}

async fn withdraw(
    State(calls): State<Calls>,
    Path((task, item)): Path<(String, String)>,
) -> StatusCode {
    calls.lock().unwrap().push((task, item));
    StatusCode::NO_CONTENT
}

#[tokio::test]
async fn the_session_queue_streams_and_a_message_can_be_withdrawn() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let calls = Arc::new(Mutex::new(Vec::new()));
            let router = Router::new()
                .route("/streams/tasks/:id/queue", get(queue_stream))
                .route("/rpc/tasks/:id/queue/:item_id", delete(withdraw))
                .with_state(calls.clone());
            let (address, _server) = super::support::serve(router).await;

            let client = backend_client::native_client(address);
            let task_id: TaskId = TASK_ID.parse().unwrap();
            let item_id: Uuid = ITEM_ID.parse().unwrap();

            let mut events = client.subscribe_session_queue(task_id);
            let document = match events.recv().await.unwrap() {
                StreamEvent::Snapshot(document) | StreamEvent::Update(document) => document,
                other => panic!("expected the queue, got {other:?}"),
            };
            let items = document.collection_as::<SessionQueueItem>("session_queue");
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].id, item_id);
            assert_eq!(items[0].prompt, "Also cover logout");

            client
                .withdraw_queued_message(task_id, item_id)
                .await
                .unwrap();
            assert_eq!(
                calls.lock().unwrap().as_slice(),
                [(TASK_ID.to_string(), ITEM_ID.to_string())]
            );
        })
        .await;
}

async fn record_body(
    State(calls): State<Bodies>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    body: String,
) -> impl IntoResponse {
    calls
        .lock()
        .unwrap()
        .push((method.to_string(), uri.path().to_string(), body));
    let response = if uri.path().ends_with("/send") {
        serde_json::json!({ "started": false })
    } else if uri.path().ends_with("/queue") && method == axum::http::Method::POST {
        serde_json::json!({ "queued": true, "position": 2 })
    } else {
        return StatusCode::NO_CONTENT.into_response();
    };
    axum::Json(response).into_response()
}

#[tokio::test]
async fn a_message_can_be_queued_edited_reordered_and_sent_now() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let calls = Arc::new(Mutex::new(Vec::new()));
            let router = Router::new()
                .route("/rpc/tasks/:id/queue", post(record_body).put(record_body))
                .route("/rpc/tasks/:id/queue/:item_id", patch(record_body))
                .route("/rpc/tasks/:id/queue/:item_id/send", post(record_body))
                .with_state(calls.clone());
            let (address, _server) = super::support::serve(router).await;

            let client = backend_client::native_client(address);
            let task_id: TaskId = TASK_ID.parse().unwrap();
            let item_id: Uuid = ITEM_ID.parse().unwrap();

            let queued = client
                .queue_task_message(task_id, &SendTaskMessageRequest::auto("next"))
                .await
                .unwrap();
            assert!(queued.queued);
            assert_eq!(queued.position, Some(2));
            client
                .edit_queued_message(task_id, item_id, "next, revised")
                .await
                .unwrap();
            client
                .reorder_session_queue(task_id, &[item_id])
                .await
                .unwrap();
            let sent = client
                .send_queued_message_now(task_id, item_id)
                .await
                .unwrap();
            assert!(!sent.started);

            let calls = calls.lock().unwrap();
            let queue = format!("/rpc/tasks/{TASK_ID}/queue");
            let item = format!("{queue}/{ITEM_ID}");
            assert_eq!(calls[0].0, "POST");
            assert_eq!(calls[0].1, queue);
            assert!(calls[0].2.contains("\"prompt\":\"next\""));
            assert_eq!(
                (
                    calls[1].0.as_str(),
                    calls[1].1.as_str(),
                    calls[1].2.as_str()
                ),
                ("PATCH", item.as_str(), r#"{"prompt":"next, revised"}"#)
            );
            assert_eq!(
                (calls[2].0.as_str(), calls[2].1.as_str()),
                ("PUT", queue.as_str())
            );
            assert_eq!(calls[2].2, format!(r#"{{"item_ids":["{ITEM_ID}"]}}"#));
            assert_eq!(
                (calls[3].0.as_str(), calls[3].1.as_str()),
                ("POST", format!("{item}/send").as_str())
            );
        })
        .await;
}
