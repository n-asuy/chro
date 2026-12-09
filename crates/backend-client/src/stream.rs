//! WebSocket subscription to the backend's patch streams.
//!
//! The upstream contract is "initial snapshot, then live patches", and the
//! reference frontend force-reconnects when the first message does not arrive
//! within a fixed window. This client reproduces that behavior: it reconnects
//! on a stalled first message and on unexpected disconnects, and it starts
//! each connection from a fresh document because the server always re-sends a
//! snapshot.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use futures::StreamExt;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::Message;

use crate::document::PatchDocument;
use crate::frame::StreamFrame;

/// Matches the upstream frontend's first-message timeout.
pub const FIRST_MESSAGE_STALL: Duration = Duration::from_millis(15_000);
/// Matches the upstream frontend's WebSocket-upgrade watchdog. Without this,
/// a hung HTTP upgrade never reaches the first-message watchdog.
pub const CONNECT_TIMEOUT: Duration = Duration::from_millis(15_000);
/// Initial backoff before re-dialing a dropped or stalled stream.
pub const RECONNECT_DELAY: Duration = Duration::from_millis(500);
/// Ceiling for the exponential reconnect backoff.
pub const RECONNECT_DELAY_MAX: Duration = Duration::from_secs(8);
/// An endpoint that has never opened is normally stale or permanently
/// unavailable. Match the original bounded initial retry policy; a stream that
/// opened once continues retrying indefinitely across backend restarts.
pub const MAX_INITIAL_CONNECT_ATTEMPTS: usize = 5;
/// Log consumers render at frame cadence. Bound full-document publication
/// while still delivering the first snapshot and terminal state immediately.
const LOG_DOCUMENT_WINDOW: Duration = Duration::from_millis(16);

/// Next reconnect delay: double up to the ceiling. Resets to the base after a
/// connection that actually delivered a stream (see `subscribe`).
fn next_reconnect_delay(current: Duration) -> Duration {
    (current * 2).min(RECONNECT_DELAY_MAX)
}

/// What a subscriber observes. The document is rebuilt from scratch on every
/// reconnect, so `Snapshot` marks "discard what you had and take this".
pub use backend_protocol::stream::StreamEvent;

pub use backend_protocol::stream::websocket_base;

/// Subscribe to a stream path (e.g. `/streams/tasks?project_id=...`).
///
/// `root` seeds every connection's document so the stream's first patch (often
/// a `replace` against an existing container) applies. The task stream expects
/// `{"tasks":{}}`, log streams `{"entries":[]}`.
///
/// Events are delivered on the returned channel until the caller drops it or
/// the stream finishes. Reconnection is automatic and transparent apart from a
/// `Disconnected` event followed by a fresh `Snapshot`.
pub fn subscribe(base_url: &str, path: &str, root: Value) -> mpsc::UnboundedReceiver<StreamEvent> {
    subscribe_with_auth(base_url, path, root, None)
}

pub(crate) fn subscribe_with_auth(
    base_url: &str,
    path: &str,
    root: Value,
    auth_token: Option<Arc<str>>,
) -> mpsc::UnboundedReceiver<StreamEvent> {
    let url = format!("{}{}", websocket_base(base_url), path);
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut delay = RECONNECT_DELAY;
        let mut ever_connected = false;
        let mut initial_failures = 0usize;
        loop {
            let mut connected = false;
            let result =
                run_connection(&url, auth_token.as_deref(), &root, &tx, &mut connected).await;
            if connected {
                ever_connected = true;
                initial_failures = 0;
                delay = RECONNECT_DELAY;
            }
            match result {
                // The stream ended cleanly: nothing more will ever arrive.
                Ok(true) => break,
                Ok(false) => {
                    // The connection worked; a clean close is not a failure
                    // streak, so the backoff starts over.
                    delay = RECONNECT_DELAY;
                    if tx
                        .send(StreamEvent::Disconnected("stream closed".into()))
                        .is_err()
                    {
                        break;
                    }
                }
                Err(err) => {
                    delay = next_reconnect_delay(delay);
                    if tx
                        .send(StreamEvent::Disconnected(format!("{err:#}")))
                        .is_err()
                    {
                        break;
                    }
                }
            }
            if !connected && !ever_connected {
                initial_failures += 1;
                if initial_failures > MAX_INITIAL_CONNECT_ATTEMPTS {
                    let _ = tx.send(StreamEvent::Disconnected("Unable to connect".into()));
                    break;
                }
            }
            // Stop retrying once every subscriber has gone away.
            if tx.is_closed() {
                break;
            }
            tokio::time::sleep(delay).await;
        }
    });
    rx
}

/// Drive one connection. `Ok(true)` means the stream finished for good.
async fn run_connection(
    url: &str,
    auth_token: Option<&str>,
    root: &Value,
    tx: &mpsc::UnboundedSender<StreamEvent>,
    connected: &mut bool,
) -> Result<bool> {
    let request = crate::auth::websocket_request(url, auth_token)?;
    let (socket, _response) =
        tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(request))
            .await
            .with_context(|| format!("connect {url} timed out after {CONNECT_TIMEOUT:?}"))?
            .with_context(|| format!("connect {url}"))?;
    *connected = true;
    let (_write, mut read) = socket.split();

    let mut document = PatchDocument::with_root(root.clone());
    // Two independent gates: the stall timeout disarms on ANY first frame,
    // while Snapshot-vs-Update classification turns on the first PATCH: a
    // non-patch preamble (session id, prompt) must not demote the first
    // patch to an Update.
    let mut seen_first = false;
    let mut seen_first_patch = false;
    let coalesce_documents = root.get("entries").is_some_and(Value::is_array);
    let mut pending_deadline = None;

    loop {
        let next = if let Some(deadline) = pending_deadline {
            tokio::select! {
                biased;
                _ = tokio::time::sleep_until(deadline) => {
                    if !flush_log_document(&document, &mut pending_deadline, tx) {
                        return Ok(true);
                    }
                    continue;
                }
                next = read.next() => next,
            }
        } else if seen_first {
            read.next().await
        } else {
            // Reconnect rather than hang when the snapshot never lands.
            match tokio::time::timeout(FIRST_MESSAGE_STALL, read.next()).await {
                Ok(next) => next,
                Err(_) => anyhow::bail!("no first message within {FIRST_MESSAGE_STALL:?}"),
            }
        };

        let Some(message) = next else {
            flush_log_document(&document, &mut pending_deadline, tx);
            return Ok(false);
        };
        let message = match message {
            Ok(message) => message,
            Err(error) => {
                flush_log_document(&document, &mut pending_deadline, tx);
                return Err(error).context("read websocket frame");
            }
        };

        let text = match message {
            Message::Text(text) => text.to_string(),
            Message::Binary(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            // A normal-closure frame is the server saying this stream is over
            // for good: the run finished, or it could not be served at all.
            // Reconnecting into it only reopens the same dead end. Any other
            // close is a transport drop and stays retryable.
            Message::Close(frame) => {
                flush_log_document(&document, &mut pending_deadline, tx);
                let complete = frame.is_some_and(|frame| frame.code == CloseCode::Normal);
                if complete {
                    let _ = tx.send(StreamEvent::Finished);
                }
                return Ok(complete);
            }
            // Ping/Pong are handled by the transport.
            _ => continue,
        };

        let Some(frame) = StreamFrame::decode(&text) else {
            tracing::warn!(target: "backend", %text, "undecodable stream frame");
            continue;
        };

        let event = match frame {
            StreamFrame::JsonPatch(patch) => {
                if let Err(error) = document.apply(&patch) {
                    flush_log_document(&document, &mut pending_deadline, tx);
                    return Err(error);
                }
                seen_first = true;
                // A snapshot sent in parts is delivered once, when its last
                // part lands: no subscriber ever sees a partial collection.
                if document
                    .root()
                    .pointer(server_contract::SNAPSHOT_PENDING_PATH)
                    .is_some()
                {
                    continue;
                }
                let first_patch = !seen_first_patch;
                seen_first_patch = true;
                if first_patch {
                    StreamEvent::Snapshot(document.clone())
                } else if coalesce_documents {
                    pending_deadline
                        .get_or_insert_with(|| tokio::time::Instant::now() + LOG_DOCUMENT_WINDOW);
                    continue;
                } else {
                    StreamEvent::Update(document.clone())
                }
            }
            StreamFrame::Finished => {
                flush_log_document(&document, &mut pending_deadline, tx);
                let _ = tx.send(StreamEvent::Finished);
                return Ok(true);
            }
            // A reported failure is not itself terminal — the server decides
            // that with the close frame that follows — so surface the reason
            // and keep reading instead of racing into a reconnect that would
            // replace it with generic connection churn.
            StreamFrame::Error(error) => {
                flush_log_document(&document, &mut pending_deadline, tx);
                StreamEvent::Disconnected(error)
            }
            other => {
                flush_log_document(&document, &mut pending_deadline, tx);
                seen_first = true;
                StreamEvent::Frame(other)
            }
        };

        if tx.send(event).is_err() {
            // Subscriber dropped; treat as a clean end.
            return Ok(true);
        }
    }
}

fn flush_log_document(
    document: &PatchDocument,
    pending_deadline: &mut Option<tokio::time::Instant>,
    tx: &mpsc::UnboundedSender<StreamEvent>,
) -> bool {
    pending_deadline.take().is_none() || tx.send(StreamEvent::Update(document.clone())).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::SinkExt as _;

    #[tokio::test]
    async fn bursty_log_replay_bounds_snapshots_and_flushes_before_completion() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(socket).await.unwrap();
            for index in 0..100 {
                let patch = serde_json::json!({"JsonPatch":[{"op":"add", "path":format!("/entries/{index}"), "value":{"index":index,"content":"x".repeat(8192),"future_metadata":{"retained":index}}}]});
                socket.feed(Message::Text(patch.to_string())).await.unwrap();
            }
            socket
                .feed(Message::Text(r#"{"finished":true}"#.into()))
                .await
                .unwrap();
            socket.flush().await.unwrap();
        });
        let mut events = subscribe(
            &format!("http://{address}"),
            "/streams/task-runs/fixture/logs",
            serde_json::json!({"entries":[]}),
        );
        let (snapshots, latest) = tokio::time::timeout(Duration::from_secs(10), async {
            let mut count = 0;
            let mut latest = None;
            while let Some(event) = events.recv().await {
                match event {
                    StreamEvent::Snapshot(document) | StreamEvent::Update(document) => {
                        count += 1;
                        latest = Some(document);
                    }
                    StreamEvent::Finished => return (count, latest.unwrap()),
                    StreamEvent::Disconnected(error) => panic!("replay failed: {error}"),
                    StreamEvent::Frame(_) => {}
                }
            }
            panic!("replay ended without completion")
        })
        .await
        .expect("burst replay completes");
        server.await.unwrap();
        assert!(
            snapshots <= 25,
            "100 rapid patches must publish at most 25 full documents; got {snapshots}"
        );
        println!("replay_burst patches=100 full_documents={snapshots}");
        let entries = latest.collection("entries");
        assert_eq!(entries.len(), 100);
        for (index, entry) in entries.iter().enumerate() {
            assert_eq!(entry["index"], index);
            assert_eq!(entry["future_metadata"]["retained"], index);
        }
    }

    #[tokio::test]
    async fn log_error_flushes_the_latest_document_before_reporting_failure() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(socket).await.unwrap();
            for index in 0..2 {
                let patch = serde_json::json!({"JsonPatch":[{"op":"add","path":format!("/entries/{index}"),"value":{"index":index}}]});
                socket.feed(Message::Text(patch.to_string())).await.unwrap();
            }
            socket
                .feed(Message::Text(r#"{"error":"fixture failure"}"#.into()))
                .await
                .unwrap();
            socket.flush().await.unwrap();
        });
        let mut events = subscribe(
            &format!("http://{address}"),
            "/streams/task-runs/fixture/logs",
            serde_json::json!({"entries":[]}),
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut latest_count = 0;
            while let Some(event) = events.recv().await {
                match event {
                    StreamEvent::Snapshot(document) | StreamEvent::Update(document) => {
                        latest_count = document.collection("entries").len()
                    }
                    StreamEvent::Disconnected(error) => {
                        assert_eq!(
                            latest_count, 2,
                            "failure must not overtake the last valid patch"
                        );
                        assert_eq!(error, "fixture failure");
                        return;
                    }
                    _ => {}
                }
            }
            panic!("replay ended without its error");
        })
        .await
        .expect("error is delivered");
        server.await.unwrap();
    }

    #[test]
    fn reconnect_backoff_doubles_and_caps() {
        let d1 = next_reconnect_delay(RECONNECT_DELAY);
        assert_eq!(d1, RECONNECT_DELAY * 2);
        let mut d = RECONNECT_DELAY;
        for _ in 0..16 {
            d = next_reconnect_delay(d);
        }
        assert_eq!(d, RECONNECT_DELAY_MAX);
    }

    /// A server that reports a failure and then closes normally is done: the
    /// reason must reach the subscriber, and no reconnect may follow (the run's
    /// worktree is gone; redialing only reproduces the same error forever).
    #[tokio::test]
    async fn a_normal_close_after_an_error_ends_the_subscription() {
        use tokio_tungstenite::tungstenite::protocol::CloseFrame;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = connections.clone();
        let server = tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut socket = tokio_tungstenite::accept_async(socket).await.unwrap();
                socket
                    .send(Message::Text(r#"{"error":"worktree is gone"}"#.into()))
                    .await
                    .unwrap();
                socket
                    .close(Some(CloseFrame {
                        code: CloseCode::Normal,
                        reason: "diff stream ended".into(),
                    }))
                    .await
                    .unwrap();
            }
        });

        let mut events = subscribe(
            &format!("http://{address}"),
            "/rpc/task-runs/run/diff",
            serde_json::json!({"diffs": {}}),
        );
        let reported = tokio::time::timeout(Duration::from_secs(5), async {
            let mut reported = Vec::new();
            while let Some(event) = events.recv().await {
                if let StreamEvent::Disconnected(error) = event {
                    reported.push(error);
                }
            }
            reported
        })
        .await
        .expect("the subscription ends instead of reconnecting");
        server.abort();

        assert_eq!(reported, vec!["worktree is gone".to_string()]);
        assert_eq!(connections.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_snapshot_sent_in_parts_is_delivered_once_complete() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(socket).await.unwrap();
            let pending = server_contract::SNAPSHOT_PENDING_PATH;
            for payload in [
                serde_json::json!([
                    {"op": "replace", "path": "/tasks", "value": {"a": {"id": "a"}}},
                    {"op": "add", "path": pending, "value": true},
                ]),
                serde_json::json!([{"op": "add", "path": "/tasks/b", "value": {"id": "b"}}]),
                serde_json::json!([
                    {"op": "add", "path": "/tasks/c", "value": {"id": "c"}},
                    {"op": "remove", "path": pending},
                ]),
                serde_json::json!([{"op": "replace", "path": "/tasks/a", "value": {"id": "a", "v": 2}}]),
            ] {
                let frame = serde_json::json!({"type": "json_patch", "payload": payload});
                socket.send(Message::Text(frame.to_string())).await.unwrap();
            }
            socket
                .send(Message::Text(r#"{"finished":true}"#.into()))
                .await
                .unwrap();
        });

        let mut events = subscribe(
            &format!("http://{address}"),
            "/streams/tasks",
            serde_json::json!({"tasks": {}}),
        );
        let mut documents = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(event) = events.recv().await {
                match event {
                    StreamEvent::Snapshot(document) => documents.push(("snapshot", document)),
                    StreamEvent::Update(document) => documents.push(("update", document)),
                    StreamEvent::Finished => break,
                    other => panic!("unexpected {other:?}"),
                }
            }
        })
        .await
        .unwrap();
        server.await.unwrap();

        let kinds = documents.iter().map(|(kind, _)| *kind).collect::<Vec<_>>();
        assert_eq!(
            kinds,
            ["snapshot", "update"],
            "no partial list is ever delivered"
        );
        let snapshot = &documents[0].1;
        assert_eq!(snapshot.collection("tasks").len(), 3);
        assert!(snapshot
            .root()
            .pointer(server_contract::SNAPSHOT_PENDING_PATH)
            .is_none());
    }

    #[tokio::test]
    async fn reconnect_emits_a_fresh_snapshot_after_a_non_patch_preamble() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for revision in 1..=2 {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = tokio_tungstenite::accept_async(socket).await.unwrap();
                if revision == 1 {
                    socket
                        .send(Message::Text(
                            r#"{"type":"stdout","payload":"ready"}"#.into(),
                        ))
                        .await
                        .unwrap();
                }
                let patch = serde_json::json!({
                    "type": "json_patch",
                    "payload": [{
                        "op": "replace",
                        "path": "/tasks",
                        "value": {
                            format!("task-{revision}"): {
                                "id": format!("task-{revision}"),
                                "revision": revision,
                            }
                        }
                    }]
                });
                socket.send(Message::Text(patch.to_string())).await.unwrap();
                if revision == 1 {
                    socket.close(None).await.unwrap();
                } else {
                    socket
                        .send(Message::Text(r#"{"finished":true}"#.into()))
                        .await
                        .unwrap();
                }
            }
        });

        let mut events = subscribe(
            &format!("http://{address}"),
            "/streams/tasks",
            serde_json::json!({"tasks": {}}),
        );
        let mut snapshots = Vec::new();
        let mut saw_preamble = false;
        let mut saw_disconnect = false;
        let mut saw_finished = false;
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(event) = events.recv().await {
                match event {
                    StreamEvent::Snapshot(document) => snapshots.push(document),
                    StreamEvent::Frame(StreamFrame::Stdout(value)) => {
                        assert_eq!(value, "ready");
                        saw_preamble = true;
                    }
                    StreamEvent::Disconnected(_) => saw_disconnect = true,
                    StreamEvent::Finished => {
                        saw_finished = true;
                        break;
                    }
                    StreamEvent::Update(_) | StreamEvent::Frame(_) => {}
                }
            }
        })
        .await
        .expect("reconnect sequence completes");
        server.await.unwrap();

        assert!(saw_preamble);
        assert!(saw_disconnect);
        assert!(saw_finished);
        assert_eq!(snapshots.len(), 2);
        assert!(snapshots[0].root()["tasks"].get("task-1").is_some());
        assert!(snapshots[1].root()["tasks"].get("task-1").is_none());
        assert_eq!(snapshots[1].root()["tasks"]["task-2"]["revision"], 2);
    }
}
