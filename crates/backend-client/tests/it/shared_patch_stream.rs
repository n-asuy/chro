use super::support::subscribe;
use backend_api::feeds::{
    next_patch_reconnect_delay as next_reconnect_delay, PATCH_RECONNECT_DELAY as RECONNECT_DELAY,
    RECONNECT_DELAY_MAX,
};
use backend_client::{StreamEvent, StreamFrame};
use futures::SinkExt as _;
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::{protocol::frame::coding::CloseCode, Message};

#[tokio::test]
async fn bursty_log_replay_bounds_snapshots_and_flushes_before_completion() {
    tokio::task::LocalSet::new().run_until(async {
        let _drivers = backend_api::test_support::install_tokio();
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
    }).await;
}

#[tokio::test]
async fn log_error_flushes_the_latest_document_before_reporting_failure() {
    tokio::task::LocalSet::new().run_until(async {
        let _drivers = backend_api::test_support::install_tokio();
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
    }).await;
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
    tokio::task::LocalSet::new()
        .run_until(async {
            let _drivers = backend_api::test_support::install_tokio();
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
        })
        .await;
}

#[tokio::test]
async fn a_snapshot_sent_in_parts_is_delivered_once_complete() {
    tokio::task::LocalSet::new().run_until(async {
        let _drivers = backend_api::test_support::install_tokio();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let release = Arc::new(tokio::sync::Notify::new());
    let server_release = release.clone();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(socket).await.unwrap();
        let pending = server_contract::SNAPSHOT_PENDING_PATH;
        for (index, payload) in [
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
        ].into_iter().enumerate() {
            if index == 3 { server_release.notified().await; }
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
                StreamEvent::Snapshot(document) => {
                    documents.push(("snapshot", document));
                    release.notify_one();
                },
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
    }).await;
}

#[tokio::test]
async fn reconnect_emits_a_fresh_snapshot_after_a_non_patch_preamble() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _drivers = backend_api::test_support::install_tokio();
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
        })
        .await;
}
