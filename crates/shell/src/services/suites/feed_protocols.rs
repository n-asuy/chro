//! Feed protocols over the transport: snapshots, live patches, multi-part
//! snapshots, out-of-order patch recovery, reconnect backoff, the first
//! message watchdog, log coalescing, event buses and notifications. Time is
//! paused, so every delay is exact.

use std::future::Future;
use std::rc::Rc;
use std::time::Duration;

use ::tokio::time::Instant;
use backend_api::rt::sync::mpsc::UnboundedReceiver;
use backend_protocol::{
    AppEventStreamEvent, GitScope, KeyedEvent, ProjectId, RepoEventStreamEvent, RunId, StreamEvent,
    TaskId,
};
use serde_json::json;
use ui_core::host::HostError;
use uuid::Uuid;

use super::scripted_transport::ScriptedTransport;
use crate::services::backend::Backend;
use crate::services::feeds::KeyedFeedEvent;

fn run_paused<F: Future>(future: F) -> F::Output {
    let runtime = ::tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    ::tokio::task::LocalSet::new().block_on(&runtime, async {
        let _drivers = backend_api::test_support::install_tokio();
        future.await
    })
}

fn backend(transport: &Rc<ScriptedTransport>) -> Backend {
    Backend::new(transport.clone())
}

async fn next<T>(events: &mut UnboundedReceiver<T>) -> T {
    ::tokio::time::timeout(Duration::from_secs(600), events.recv())
        .await
        .expect("an event arrives")
        .expect("the feed is still open")
}

fn task() -> TaskId {
    TaskId::from_uuid(Uuid::from_u128(3))
}

fn patch(operations: serde_json::Value) -> serde_json::Value {
    json!({ "JsonPatch": operations })
}

fn titles(event: &StreamEvent) -> Vec<String> {
    let document = match event {
        StreamEvent::Snapshot(document) | StreamEvent::Update(document) => document,
        other => panic!("expected a document, got {other:?}"),
    };
    let mut titles: Vec<String> = document
        .collection("tasks")
        .iter()
        .map(|task| task["title"].as_str().unwrap_or_default().to_owned())
        .collect();
    titles.sort();
    titles
}

#[test]
fn the_first_patch_is_a_snapshot_and_later_patches_are_updates() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        let peer = transport.accept();
        let mut events = backend(&transport).subscribe_tasks(None);
        peer.json(patch(
            json!([{"op": "add", "path": "/tasks/a", "value": {"title": "A"}}]),
        ));
        let first = next(&mut events).await;
        assert!(matches!(first, StreamEvent::Snapshot(_)));
        assert_eq!(titles(&first), ["A"]);
        peer.json(patch(
            json!([{"op": "add", "path": "/tasks/b", "value": {"title": "B"}}]),
        ));
        let second = next(&mut events).await;
        assert!(matches!(second, StreamEvent::Update(_)));
        assert_eq!(titles(&second), ["A", "B"]);
        assert_eq!(transport.opened.borrow().as_slice(), ["/streams/tasks"]);
    });
}

/// The server sends a large state as hundreds of one-item patches at once.
/// Copying and handing over the whole document for each made a session
/// card's change statistics quadratic in its file count.
#[test]
fn patches_that_arrive_together_reach_the_consumer_as_one_document() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        let peer = transport.accept();
        let mut events = backend(&transport).subscribe_tasks(None);
        for index in 0..100 {
            peer.json(patch(json!([{
                "op": "add",
                "path": format!("/tasks/t{index:03}"),
                "value": {"title": format!("T{index:03}")}
            }])));
        }
        let snapshot = next(&mut events).await;
        assert!(matches!(snapshot, StreamEvent::Snapshot(_)));
        assert_eq!(titles(&snapshot).len(), 100);

        peer.json(patch(
            json!([{"op": "add", "path": "/tasks/u1", "value": {"title": "U1"}}]),
        ));
        peer.json(patch(
            json!([{"op": "add", "path": "/tasks/u2", "value": {"title": "U2"}}]),
        ));
        let update = next(&mut events).await;
        assert!(matches!(update, StreamEvent::Update(_)));
        assert_eq!(titles(&update).len(), 102);
        assert!(
            ::tokio::time::timeout(Duration::from_secs(1), events.recv())
                .await
                .is_err(),
            "one document per burst"
        );
    });
}

#[test]
fn a_non_patch_preamble_does_not_demote_the_snapshot() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        let peer = transport.accept();
        let mut events =
            backend(&transport).subscribe_run_logs(RunId::from_uuid(Uuid::from_u128(2)));
        peer.json(json!({"SessionId": "session-1"}));
        assert!(matches!(next(&mut events).await, StreamEvent::Frame(_)));
        peer.json(patch(
            json!([{"op": "add", "path": "/entries/0", "value": {"n": 0}}]),
        ));
        assert!(matches!(next(&mut events).await, StreamEvent::Snapshot(_)));
    });
}

#[test]
fn a_snapshot_sent_in_parts_is_delivered_once_complete() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        let peer = transport.accept();
        let mut events = backend(&transport).subscribe_tasks(None);
        peer.json(patch(json!([
            {"op": "add", "path": "/snapshot_pending", "value": true},
            {"op": "add", "path": "/tasks/a", "value": {"title": "A"}}
        ])));
        peer.json(patch(json!([
            {"op": "add", "path": "/tasks/b", "value": {"title": "B"}},
            {"op": "remove", "path": "/snapshot_pending"}
        ])));
        let snapshot = next(&mut events).await;
        assert!(matches!(snapshot, StreamEvent::Snapshot(_)));
        assert_eq!(titles(&snapshot), ["A", "B"]);
    });
}

/// A session's runs open on a window and then change run by run: the
/// consumer receives the changed run alone, never the collection again.
#[test]
fn run_streams_open_on_a_window_and_send_only_changed_runs() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        let peer = transport.accept();
        let mut events = backend(&transport).subscribe_task_runs(task());
        peer.json(patch(json!([
            {"op": "replace", "path": "/task_runs", "value": {"r1": {"id": "r1"}}},
            {"op": "add", "path": "/run_window", "value": {"has_older": true}},
            {"op": "add", "path": "/snapshot_pending", "value": true}
        ])));
        peer.json(patch(json!([
            {"op": "add", "path": "/task_runs/r2", "value": {"id": "r2"}},
            {"op": "remove", "path": "/snapshot_pending"}
        ])));
        match next(&mut events).await {
            KeyedFeedEvent::Changes(changes) => match changes.as_slice() {
                [KeyedEvent::Snapshot { rows, meta }] => {
                    assert_eq!(rows.len(), 2, "the parts arrive as one snapshot");
                    assert_eq!(meta, &Some(json!({"has_older": true})));
                }
                other => panic!("expected the snapshot, got {other:?}"),
            },
            other => panic!("expected the snapshot, got {other:?}"),
        }
        peer.json(patch(json!([
            {"op": "replace", "path": "/task_runs/r2", "value": {"id": "r2", "status": "completed"}}
        ])));
        assert!(matches!(
            next(&mut events).await,
            KeyedFeedEvent::Changes(changes)
                if changes == [KeyedEvent::Upsert(json!({"id": "r2", "status": "completed"}))]
        ));
        assert_eq!(
            *transport.opened.borrow(),
            [format!(
                "/streams/tasks/{}/runs?window={}",
                task(),
                backend_protocol::TURN_PAGE_SIZE
            )]
        );
    });
}

#[test]
fn a_dropped_connection_reconnects_into_a_fresh_snapshot() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        let first = transport.accept();
        let second = transport.accept();
        let mut events = backend(&transport).subscribe_task_runs(task());
        first.json(patch(
            json!([{"op": "replace", "path": "/task_runs", "value": {"r1": {"id": "r1"}}}]),
        ));
        assert!(matches!(
            next(&mut events).await,
            KeyedFeedEvent::Changes(changes) if matches!(changes.as_slice(), [KeyedEvent::Snapshot { .. }])
        ));
        first.fail(HostError::Disconnected);
        let dropped = Instant::now();
        assert!(matches!(
            next(&mut events).await,
            KeyedFeedEvent::Disconnected(reason) if reason == "stream closed"
        ));
        second.json(patch(
            json!([{"op": "replace", "path": "/task_runs", "value": {"r2": {"id": "r2"}}}]),
        ));
        match next(&mut events).await {
            KeyedFeedEvent::Changes(changes) => match changes.as_slice() {
                [KeyedEvent::Snapshot { rows, .. }] => {
                    assert_eq!(rows.len(), 1, "the old connection's rows are discarded");
                    assert_eq!(rows[0]["id"], "r2");
                }
                other => panic!("expected a fresh snapshot, got {other:?}"),
            },
            other => panic!("expected a fresh snapshot, got {other:?}"),
        }
        assert_eq!(dropped.elapsed(), Duration::from_millis(500));
        assert_eq!(transport.opened_count(), 2);
    });
}

#[test]
fn out_of_order_operations_are_absorbed_without_a_reconnect() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        let peer = transport.accept();
        let mut events = backend(&transport).subscribe_tasks(None);
        peer.json(patch(
            json!([{"op": "add", "path": "/tasks/a", "value": {"title": "A"}}]),
        ));
        assert!(matches!(next(&mut events).await, StreamEvent::Snapshot(_)));
        // A replace that arrives before the add creating its parent cannot
        // apply and is dropped; a replace of a missing member upserts it.
        peer.json(patch(
            json!([{"op": "replace", "path": "/tasks/missing/title", "value": "late"}]),
        ));
        assert_eq!(titles(&next(&mut events).await), ["A"]);
        peer.json(patch(
            json!([{"op": "replace", "path": "/tasks/c", "value": {"title": "C"}}]),
        ));
        assert_eq!(titles(&next(&mut events).await), ["A", "C"]);
        assert_eq!(transport.opened_count(), 1);
    });
}

/// A session row as the sidebar task stream carries it.
fn session_row(id: TaskId, status: &str, archive_reason: Option<&str>) -> serde_json::Value {
    let mut row = json!({
        "id": id, "project_id": Uuid::from_u128(1), "title": "Session", "status": status,
        "worktree_deleted": false, "awaiting_input": false, "sort_order": 0,
        "created_at": "2026-12-04T00:00:00Z", "updated_at": "2026-12-04T00:00:00Z",
    });
    if let Some(reason) = archive_reason {
        row["archive_reason"] = json!(reason);
        row["archived_at"] = json!("2026-12-04T01:00:00Z");
    }
    row
}

/// The tasks the session list publishes from a task stream event.
fn published_tasks(event: &StreamEvent) -> Vec<backend_protocol::types::Task> {
    match event {
        StreamEvent::Snapshot(document) | StreamEvent::Update(document) => {
            document.collection_as("tasks")
        }
        other => panic!("expected a document, got {other:?}"),
    }
}

/// A manual archive reaches the desktop as the archived row with its reason,
/// the same as an automatic one: folded the way the session list folds the
/// stream, the session counts as newly archived and its tabs are the ones to
/// close. A deletion is a removal and closes nothing through this path.
#[test]
fn an_archived_row_on_the_task_stream_closes_that_sessions_tabs() {
    use crate::session_grouping::{observe_archive_transitions, tabs_showing};
    use workspace::{Tab, TabKind};

    run_paused(async {
        let transport = ScriptedTransport::new();
        let peer = transport.accept();
        let mut events = backend(&transport).subscribe_tasks(None);
        let archived = TaskId::from_uuid(Uuid::from_u128(3));
        let deleted = TaskId::from_uuid(Uuid::from_u128(4));
        peer.json(patch(json!([
            {"op": "add", "path": format!("/tasks/{archived}"), "value": session_row(archived, "completed", None)},
            {"op": "add", "path": format!("/tasks/{deleted}"), "value": session_row(deleted, "completed", None)},
        ])));
        let snapshot = published_tasks(&next(&mut events).await);
        assert_eq!(snapshot.len(), 2);
        let (observed, newly_archived) =
            observe_archive_transitions(&Default::default(), &snapshot);
        assert!(newly_archived.is_empty());

        peer.json(patch(json!([
            {"op": "replace", "path": format!("/tasks/{archived}"), "value": session_row(archived, "cancelled", Some("manual"))},
            {"op": "remove", "path": format!("/tasks/{deleted}")},
        ])));
        let update = published_tasks(&next(&mut events).await);
        assert_eq!(
            update
                .iter()
                .map(|task| (task.id, task.archive_reason))
                .collect::<Vec<_>>(),
            [(archived, Some(backend_protocol::ArchiveReason::Manual))]
        );
        let (_, newly_archived) = observe_archive_transitions(&observed, &update);
        assert_eq!(newly_archived, [archived].into_iter().collect());

        let tabs = [
            Tab::new(TabKind::Session {
                task_id: Some(archived),
                run_id: None,
            }),
            Tab::new(TabKind::Overview),
            Tab::new(TabKind::Session {
                task_id: Some(deleted),
                run_id: None,
            }),
            Tab::new(TabKind::Session {
                task_id: Some(archived),
                run_id: None,
            }),
        ];
        assert_eq!(
            tabs_showing(&tabs, &newly_archived),
            [tabs[0].id, tabs[3].id]
        );
    });
}

#[test]
fn a_malformed_patch_reconnects_and_recovers_from_the_next_snapshot() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        let first = transport.accept();
        let second = transport.accept();
        let mut events = backend(&transport).subscribe_tasks(None);
        first.json(patch(
            json!([{"op": "add", "path": "/tasks/a", "value": {"title": "A"}}]),
        ));
        assert!(matches!(next(&mut events).await, StreamEvent::Snapshot(_)));
        first.json(patch(json!({"not": "a patch"})));
        let failed = Instant::now();
        assert!(matches!(
            next(&mut events).await,
            StreamEvent::Disconnected(reason) if reason.starts_with("decode RFC 6902 patch")
        ));
        second.json(patch(
            json!([{"op": "add", "path": "/tasks/b", "value": {"title": "B"}}]),
        ));
        let recovered = next(&mut events).await;
        assert!(matches!(recovered, StreamEvent::Snapshot(_)));
        assert_eq!(
            titles(&recovered),
            ["B"],
            "the failed connection's document is discarded"
        );
        assert_eq!(failed.elapsed(), Duration::from_secs(1));
    });
}

#[test]
fn read_errors_double_the_backoff_and_name_the_failure() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        for _ in 0..3 {
            transport
                .accept()
                .fail(HostError::Io("connection reset".into()));
        }
        let mut events = backend(&transport).subscribe_session_queue(task());
        let mut failures = Vec::new();
        for _ in 0..3 {
            match next(&mut events).await {
                StreamEvent::Disconnected(reason) => {
                    assert_eq!(reason, "read websocket frame: connection reset");
                    failures.push(Instant::now());
                }
                other => panic!("expected a disconnect, got {other:?}"),
            }
        }
        // Every attempt opened, so the backoff restarts at 500 ms and the
        // failure doubles it once.
        assert_eq!(failures[1] - failures[0], Duration::from_secs(1));
        assert_eq!(failures[2] - failures[1], Duration::from_secs(1));
    });
}

#[test]
fn a_run_log_close_reconnects_until_a_finished_frame() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        let first = transport.accept();
        let second = transport.accept();
        let mut events =
            backend(&transport).subscribe_run_logs(RunId::from_uuid(Uuid::from_u128(2)));
        first.json(patch(
            json!([{"op": "add", "path": "/entries/0", "value": {"n": 0}}]),
        ));
        assert!(matches!(next(&mut events).await, StreamEvent::Snapshot(_)));
        first.close();
        assert!(matches!(
            next(&mut events).await,
            StreamEvent::Disconnected(_)
        ));
        second.json(patch(
            json!([{"op": "add", "path": "/entries/0", "value": {"n": 1}}]),
        ));
        assert!(matches!(next(&mut events).await, StreamEvent::Snapshot(_)));
        second.json(json!({"finished": true}));
        assert!(matches!(next(&mut events).await, StreamEvent::Finished));
        assert!(events.recv().await.is_none());
        assert_eq!(transport.opened_count(), 2);
    });
}

#[test]
fn a_finished_frame_ends_the_feed_after_flushing_the_log_document() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        let peer = transport.accept();
        let mut events =
            backend(&transport).subscribe_run_logs(RunId::from_uuid(Uuid::from_u128(2)));
        for index in 0..50 {
            peer.json(patch(
                json!([{"op": "add", "path": format!("/entries/{index}"), "value": {"n": index}}]),
            ));
        }
        peer.json(json!({"finished": true}));
        let mut documents = 0;
        let mut last = None;
        loop {
            match next(&mut events).await {
                StreamEvent::Snapshot(document) | StreamEvent::Update(document) => {
                    documents += 1;
                    last = Some(document);
                }
                StreamEvent::Finished => break,
                other => panic!("unexpected {other:?}"),
            }
        }
        assert!(
            documents < 50,
            "log documents are coalesced, got {documents}"
        );
        assert_eq!(last.unwrap().collection("entries").len(), 50);
    });
}

#[test]
fn a_silent_connection_is_replaced_after_the_first_message_stall() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        let _silent = transport.accept();
        let second = transport.accept();
        let mut events =
            backend(&transport).subscribe_tasks(Some(ProjectId::from_uuid(Uuid::from_u128(1))));
        let started = Instant::now();
        match next(&mut events).await {
            StreamEvent::Disconnected(reason) => {
                assert_eq!(reason, "no first message within 15s");
            }
            other => panic!("expected a stall, got {other:?}"),
        }
        assert_eq!(started.elapsed(), Duration::from_secs(15));
        second.json(patch(json!([])));
        assert!(matches!(next(&mut events).await, StreamEvent::Snapshot(_)));
        assert_eq!(
            transport.opened.borrow()[1],
            format!("/streams/tasks?project_id={}", Uuid::from_u128(1))
        );
    });
}

#[test]
fn a_stream_that_never_opens_gives_up_after_the_initial_attempts() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        for _ in 0..6 {
            transport.refuse(HostError::Io(
                "connect ws://fixture/streams/tasks: refused".into(),
            ));
        }
        let mut events = backend(&transport).subscribe_tasks(None);
        let mut reasons = Vec::new();
        while let Some(event) = events.recv().await {
            match event {
                StreamEvent::Disconnected(reason) => reasons.push(reason),
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(reasons.len(), 7);
        assert!(reasons[..6]
            .iter()
            .all(|reason| reason == "connect ws://fixture/streams/tasks: refused"));
        assert_eq!(reasons[6], "Unable to connect");
        assert_eq!(transport.opened_count(), 6);
    });
}

#[test]
fn dropping_the_receiver_stops_reconnecting() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        let peer = transport.accept();
        let events = backend(&transport).subscribe_tasks(None);
        ::tokio::task::yield_now().await;
        drop(events);
        drop(peer);
        ::tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(transport.opened_count(), 1);
    });
}

#[test]
fn repository_events_surface_connections_and_reconnect_from_one_second() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        let first = transport.accept();
        let second = transport.accept();
        let scope = GitScope::Run(RunId::from_uuid(Uuid::from_u128(2)));
        let mut events = backend(&transport).subscribe_repo_events(scope);
        assert!(matches!(
            next(&mut events).await,
            RepoEventStreamEvent::Connected { reconnected: false }
        ));
        first.json(json!({"type": "unrelated", "payload": {}}));
        first.text("not json");
        first.fail(HostError::Disconnected);
        let dropped = Instant::now();
        assert!(matches!(
            next(&mut events).await,
            RepoEventStreamEvent::Disconnected(reason) if reason == "stream closed"
        ));
        assert!(matches!(
            next(&mut events).await,
            RepoEventStreamEvent::Connected { reconnected: true }
        ));
        assert_eq!(dropped.elapsed(), Duration::from_secs(1));
        second.fail(HostError::Io("reset".into()));
        assert!(matches!(
            next(&mut events).await,
            RepoEventStreamEvent::Disconnected(reason)
                if reason == "read repository event websocket frame: reset"
        ));
        assert_eq!(transport.opened.borrow()[0], scope.repo_events_path());
    });
}

#[test]
fn app_events_deliver_entries_and_end_on_a_normal_close() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        let peer = transport.accept();
        let mut events = backend(&transport).subscribe_app_events();
        assert!(matches!(
            next(&mut events).await,
            AppEventStreamEvent::Connected { reconnected: false }
        ));
        peer.json(json!({"type": "stdout", "payload": "hello"}));
        assert!(matches!(
            next(&mut events).await,
            AppEventStreamEvent::Entry(_)
        ));
        peer.close();
        assert!(events.recv().await.is_none());
        assert_eq!(transport.opened_count(), 1);
    });
}

#[test]
fn attached_file_notifications_resync_on_connect_and_name_changed_paths() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        let first = transport.accept();
        let second = transport.accept();
        let mut events = backend(&transport).subscribe_attached_workspace_files("/tmp/a b");
        assert_eq!(next(&mut events).await, None);
        first.json(json!({"relative_path": "notes/a.md"}));
        assert_eq!(next(&mut events).await.as_deref(), Some("notes/a.md"));
        first.json(json!({"other": 1}));
        first.fail(HostError::Disconnected);
        let dropped = Instant::now();
        assert_eq!(next(&mut events).await, None);
        assert_eq!(dropped.elapsed(), Duration::from_secs(1));
        drop(second);
        assert_eq!(
            transport.opened.borrow()[0],
            "/rpc/filesystem/workspace-file-events?abs_path=%2Ftmp%2Fa+b"
        );
    });
}

#[test]
fn tree_notifications_fire_on_updated_frames_only() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        let peer = transport.accept();
        let mut events =
            backend(&transport).subscribe_project_tree(ProjectId::from_uuid(Uuid::from_u128(1)));
        peer.text("noise");
        peer.text("updated");
        next(&mut events).await;
        assert!(
            !matches!(
                futures::FutureExt::now_or_never(events.recv()),
                Some(Some(()))
            ),
            "the noise frame is not a notification"
        );
    });
}

#[test]
fn requests_give_up_at_their_route_deadline() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        let backend = backend(&transport);

        let started = Instant::now();
        let error = backend.executor_profile().await.unwrap_err();
        assert_eq!(started.elapsed(), Duration::from_secs(10));
        assert_eq!(error.to_string(), "executor profile request");

        let started = Instant::now();
        backend.agent_models(false).await.unwrap_err();
        assert_eq!(started.elapsed(), Duration::from_secs(25));

        let started = Instant::now();
        let error = backend.worktree_sizes().await.unwrap_err();
        assert_eq!(started.elapsed(), Duration::from_secs(15 * 60));
        assert_eq!(error.to_string(), "developer worktree sizes request");

        let started = Instant::now();
        backend
            .send_task_message(
                task(),
                &serde_json::from_value(json!({
                    "prompt": "p",
                    "executor_profile_id": null,
                    "image_ids": null,
                    "use_worktree": null,
                    "target_branch": null
                }))
                .unwrap(),
            )
            .await
            .unwrap_err();
        assert_eq!(started.elapsed(), Duration::from_secs(15 * 60));
        assert_eq!(transport.requests.borrow().len(), 4);
    });
}

/// A session follower opens the runs, sessions and queue feeds. Releasing
/// the session closes all of them, not only the one the follower awaits.
#[test]
fn releasing_a_session_closes_every_feed_its_follower_opened() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        let peers: Vec<_> = (0..3).map(|_| transport.accept()).collect();
        let (api, _feeds) = crate::services::SharedApiState::new();
        let mut followers = std::collections::HashMap::new();
        crate::services::conversation_driver::ensure_task_follower(
            &mut followers,
            task(),
            backend(&transport),
            api.clone(),
        );
        while transport.opened_count() < 3 {
            ::tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(peers.iter().all(|peer| !peer.is_closed()));

        crate::services::conversation_driver::release_task_followers(
            &mut followers,
            [task()],
            &api,
        );
        ::tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(
            peers.iter().all(|peer| peer.is_closed()),
            "feeds left open: {:?}",
            transport.opened.borrow()
        );
        assert!(followers.is_empty());
    });
}

#[test]
fn draft_followers_open_and_close_with_the_desired_projects() {
    run_paused(async {
        let transport = ScriptedTransport::new();
        let first = transport.accept();
        let (api, _feeds) = crate::services::SharedApiState::new();
        let client = backend(&transport);
        let project = ProjectId::from_uuid(Uuid::from_u128(1));
        let mut followers = std::collections::HashMap::new();
        crate::services::conversation_driver::sync_task_draft_followers(
            &std::collections::HashSet::from([project]),
            &client,
            &api,
            &mut followers,
        );
        while transport.opened_count() < 1 {
            ::tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(transport.opened.borrow()[0].starts_with("/streams/task-drafts"));

        crate::services::conversation_driver::sync_task_draft_followers(
            &std::collections::HashSet::new(),
            &client,
            &api,
            &mut followers,
        );
        ::tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(first.is_closed());
        assert!(followers.is_empty());
    });
}
