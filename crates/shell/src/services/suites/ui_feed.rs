//! UI feed revisions, startup readiness, backend UI state and write flushes.

use super::*;

#[test]
fn startup_metadata_milestones_include_empty_initial_results_once() {
    let metrics = crate::metrics::LaunchMetrics::disabled();
    let (api, _feeds) = SharedApiState::with_launch_metrics(Some(metrics.clone()));
    for _ in 0..2 {
        api.publish_projects(Vec::new());
        api.publish_tasks(Vec::new());
        api.publish_ui_state(serde_json::Map::new());
    }
    let snapshot = metrics.launch_snapshot();
    for stage in [
        "projects_published_ms",
        "sessions_published_ms",
        "ui_state_published_ms",
    ] {
        assert_eq!(
            snapshot
                .milestones
                .iter()
                .filter(|entry| entry.name == stage)
                .count(),
            1
        );
    }
    assert!(
        !metrics.startup_metadata_received(),
        "published empty fallbacks are not successful responses"
    );
    api.mark_launch("projects_received_ms");
    api.publish_ui_state_envelope(server_contract::UiStateEnvelope {
        database: "isolated-test-database".into(),
        ui_state: serde_json::Map::new(),
        revision: String::new(),
    });
    assert!(metrics.startup_metadata_received());
}

#[test]
fn startup_content_readiness_belongs_to_the_applied_feed_snapshot() {
    let metrics = crate::metrics::LaunchMetrics::disabled();
    let (api, mut feeds) = SharedApiState::with_launch_metrics(Some(metrics.clone()));
    api.mark_launch("projects_received_ms");
    api.publish_projects(Vec::new());
    api.publish_ui_state_envelope(server_contract::UiStateEnvelope {
        database: "isolated-test-database".into(),
        ui_state: serde_json::Map::new(),
        revision: String::new(),
    });
    let before_sessions = feeds.take().unwrap();
    assert!(!before_sessions.startup_metadata_received);

    // An authoritative empty task snapshot changes no task payload. It still
    // needs a new feed so the UI can apply the readiness observation.
    api.publish_tasks(Vec::new());
    assert!(metrics.startup_metadata_received());
    assert!(!before_sessions.startup_metadata_received);
    let complete = feeds
        .take()
        .expect("metadata readiness must wake the UI even for empty results");
    assert!(complete.startup_metadata_received);
    assert!(complete.session.is_empty(), "{:?}", complete.session);
    assert!(before_sessions.ui_state.is_some());
    assert_eq!(complete.ui_state, None, "the UI state did not change");
}

#[test]
fn startup_readiness_observation_is_inactive_without_launch_metrics() {
    let (api, mut feeds) = SharedApiState::new();
    api.publish_projects(Vec::new());
    api.publish_tasks(Vec::new());
    api.mark_launch("projects_received_ms");
    assert!(feeds.take().is_none());
    api.publish_ui_state_envelope(server_contract::UiStateEnvelope {
        database: "isolated-test-database".into(),
        ui_state: serde_json::Map::new(),
        revision: String::new(),
    });
    assert!(!feeds.take().unwrap().startup_metadata_received);
}

/// The window's receiver takes each change once and remembers how far it
/// read, so the window never passes a revision around by hand.
#[test]
fn the_receiver_takes_each_change_once() {
    let (api, mut feeds) = SharedApiState::new();
    assert!(feeds.take().is_none(), "nothing was published yet");
    api.push_api_command(ApiCommand::SetTabTitle {
        tab: Uuid::from_u128(1),
        title: "First".into(),
    });
    let first = feeds.take().expect("a command revises the feed");
    assert_eq!(feeds.revision(), first.revision);
    assert_eq!(first.api_commands.len(), 1);
    assert!(feeds.take().is_none(), "the command was taken");
    api.push_api_command(ApiCommand::SetTabTitle {
        tab: Uuid::from_u128(1),
        title: "Second".into(),
    });
    let second = feeds.take().expect("a new command revises the feed");
    assert!(second.revision != first.revision);
    assert!(matches!(
        second.api_commands.as_slice(),
        [ApiCommand::SetTabTitle { title, .. }] if title == "Second"
    ));
}

fn envelope(database: &str, revision: &str) -> server_contract::UiStateEnvelope {
    server_contract::UiStateEnvelope {
        database: database.into(),
        ui_state: serde_json::Map::new(),
        revision: revision.into(),
    }
}

fn written(
    database: &str,
    previous: &str,
    revision: &str,
) -> server_contract::UiStateWriteRevision {
    server_contract::UiStateWriteRevision {
        database: database.into(),
        previous_revision: previous.into(),
        revision: revision.into(),
    }
}

#[test]
fn a_read_remembers_the_revision_it_brought() {
    let (api, _feeds) = SharedApiState::new();
    assert_eq!(api.ui_state_known_revision(), None);
    api.publish_ui_state_envelope(envelope("db", "sha256:one"));
    assert_eq!(api.ui_state_known_revision().as_deref(), Some("sha256:one"));
}

#[test]
fn a_write_applied_to_the_known_revision_advances_it_without_a_read() {
    let (api, _feeds) = SharedApiState::new();
    api.publish_ui_state_envelope(envelope("db", "sha256:one"));
    assert!(api.accept_ui_state_write(&written("db", "sha256:one", "sha256:two")));
    assert_eq!(api.ui_state_known_revision().as_deref(), Some("sha256:two"));
}

#[test]
fn a_write_applied_to_another_revision_or_database_needs_a_read() {
    for write in [
        written("db", "sha256:someone-else", "sha256:three"),
        written("other-db", "sha256:one", "sha256:two"),
    ] {
        let (api, _feeds) = SharedApiState::new();
        api.publish_ui_state_envelope(envelope("db", "sha256:one"));
        assert!(!api.accept_ui_state_write(&write));
        assert_eq!(api.ui_state_known_revision(), None);
    }
}

#[test]
fn ui_feed_waiter_wakes_only_after_the_revision_changes() {
    ::tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("test runtime")
        .block_on(async {
            let (api, mut feeds) = SharedApiState::new();
            let waiting_api = api.clone();
            let waiter = ::tokio::spawn(async move {
                waiting_api.wait_for_ui_feed_change(0).await;
            });
            ::tokio::task::yield_now().await;
            assert!(
                !waiter.is_finished(),
                "an unchanged feed must remain asleep"
            );

            api.publish_backend(BackendState::Idle);
            ::tokio::task::yield_now().await;
            assert!(
                !waiter.is_finished(),
                "publishing an identical value must not create a UI wakeup"
            );

            api.publish_ui_event(backend_protocol::UiEventPayload {
                kind: backend_protocol::UiEventKind::OpenSettings,
                data: None,
            });
            ::tokio::time::timeout(Duration::from_secs(1), waiter)
                .await
                .expect("a changed revision wakes the feed consumer")
                .expect("feed waiter task succeeds");

            let feed = feeds.take().expect("changed feed is drainable");
            let waiting_api = api.clone();
            let waiter = ::tokio::spawn(async move {
                waiting_api.wait_for_ui_feed_change(feed.revision).await;
            });
            ::tokio::task::yield_now().await;
            assert!(
                !waiter.is_finished(),
                "draining the latest revision consumes stale notification permits"
            );
            waiter.abort();
            let _ = waiter.await;
        });
}

#[test]
fn global_ui_events_are_ordered_and_delivered_exactly_once() {
    let (api, mut feeds) = SharedApiState::new();
    api.publish_ui_event(backend_protocol::UiEventPayload {
        kind: backend_protocol::UiEventKind::OpenSettings,
        data: Some(serde_json::json!({"source": "tray"})),
    });
    api.publish_ui_event(backend_protocol::UiEventPayload {
        kind: backend_protocol::UiEventKind::OpenSettings,
        data: Some(serde_json::json!({"source": "cli"})),
    });

    let first = feeds.take().unwrap();
    assert_eq!(first.ui_events.len(), 2);
    assert_eq!(first.ui_events[0].data.as_ref().unwrap()["source"], "tray");
    assert_eq!(first.ui_events[1].data.as_ref().unwrap()["source"], "cli");

    api.publish_ui_event(backend_protocol::UiEventPayload {
        kind: backend_protocol::UiEventKind::OpenSettings,
        data: None,
    });
    let second = feeds.take().unwrap();
    assert_eq!(second.ui_events.len(), 1);
    assert_eq!(second.ui_events[0].data, None);
}

#[test]
fn draft_writes_coalesce_and_retry_never_replaces_a_newer_value() {
    let (api, mut feeds) = SharedApiState::new();
    api.set_ui_value("draft".into(), Some(Value::String("old".into())));
    api.set_ui_value("draft".into(), Some(Value::String("new".into())));
    let first = api.take_ui_write_batch().1;
    assert_eq!(first.get("draft"), Some(&Value::String("new".into())));

    api.set_ui_value("draft".into(), Some(Value::String("newest".into())));
    api.requeue_ui_writes(first);
    let retried = api.take_ui_write_batch().1;
    assert_eq!(retried.get("draft"), Some(&Value::String("newest".into())));

    let mut loaded = Map::new();
    loaded.insert("draft".into(), Value::String("server".into()));
    api.publish_ui_state(loaded.clone());
    let feed = feeds
        .take()
        .expect("initial ui-state hydration revises the feed");
    loaded.insert("draft".into(), Value::String("newest".into()));
    assert_eq!(
        feed.ui_state,
        Some(
            loaded
                .into_iter()
                .map(|(key, value)| (key, Some(value)))
                .collect()
        ),
        "the first document carries every key"
    );
}

#[test]
fn local_ui_edits_revise_the_shared_store_and_survive_unrelated_events() {
    let (api, mut feeds) = SharedApiState::new();
    api.publish_ui_state(Map::from_iter([(
        "draft".into(),
        Value::String("server".into()),
    )]));
    feeds.take().unwrap();
    api.set_ui_value("draft".into(), Some(Value::String("typed".into())));
    let edited = feeds.take().expect("local overlay has a revision");
    assert_eq!(
        edited.ui_state,
        Some(HashMap::from([(
            "draft".into(),
            Some(Value::String("typed".into()))
        )])),
        "a later feed carries only the key that changed"
    );
    assert_eq!(
        api.take_ui_write_batch().1["draft"],
        Value::String("typed".into())
    );
}

#[test]
fn a_write_flush_waits_for_queued_file_writes_and_a_ui_state_pass() {
    let (api, _feeds) = SharedApiState::new();
    let project_id = ProjectId::from_uuid(Uuid::from_u128(95));
    api.request_workspace_file_operation(file_write_operation(project_id, "a.md"));
    api.request_workspace_file_operation(file_write_operation(project_id, "b.md"));
    let mut flushed = api.flush_writes();

    api.ui_state_flushed(api.ui_write_revision(), Ok(()));
    let mut requests = api.drain_workspace_file_operations();
    let failed = requests.pop().unwrap();
    api.publish_workspace_file_operation(failed, Err("disk full".into()));
    assert!(
        matches!(flushed.try_recv(), Ok(None)),
        "one save is still in flight"
    );

    let saved = requests.pop().unwrap();
    api.publish_workspace_file_operation(saved, Ok(None));
    assert!(
        matches!(flushed.try_recv(), Ok(Some(Err(_)))),
        "a failed save is not a successful flush"
    );
}

#[test]
fn a_flush_targets_the_revision_at_request_time() {
    let (api, _feeds) = SharedApiState::new();
    api.set_ui_value("draft".into(), Some(Value::String("first".into())));
    let mut first = api.flush_writes();
    let revision = api.ui_write_revision();
    api.set_ui_value("draft".into(), Some(Value::String("second".into())));
    let mut second = api.flush_writes();
    api.ui_state_flushed(revision, Ok(()));
    assert_eq!(
        first.try_recv().unwrap().unwrap().unwrap().ui_revision,
        revision
    );
    assert!(matches!(second.try_recv(), Ok(None)));
    api.ui_state_flushed(api.ui_write_revision(), Err("offline".into()));
    assert!(second.try_recv().unwrap().unwrap().is_err());
    assert!(api.ui_write_error().is_some());
}

#[test]
fn a_write_flush_does_not_wait_for_operations_asked_for_after_it() {
    let (api, _feeds) = SharedApiState::new();
    let project_id = ProjectId::from_uuid(Uuid::from_u128(96));
    let mut flushed = api.flush_writes();
    api.request_workspace_file_operation(file_write_operation(project_id, "late.md"));

    api.ui_state_flushed(api.ui_write_revision(), Ok(()));
    assert!(matches!(flushed.try_recv(), Ok(Some(Ok(_)))));
}

#[test]
fn ui_envelopes_publish_database_identity_with_the_shared_document() {
    let (api, _feeds) = SharedApiState::new();
    assert_eq!(api.ui_database(), None);
    for database in [Some("first"), Some("second"), None] {
        api.publish_ui_state_envelope(server_contract::UiStateEnvelope {
            database: database.unwrap_or_default().to_owned(),
            ui_state: serde_json::Map::new(),
            revision: String::new(),
        });
        assert_eq!(api.ui_database(), Some(database.map(str::to_owned)));
    }
}

#[test]
fn smoke_live_ui_state_reconciles_attached_roots_without_relaunch() {
    let temp = tempfile::tempdir().unwrap();
    let live_root = temp.path().join("live-extra");
    let native_root = temp.path().join("native-extra");
    let (api, _feeds) = SharedApiState::new();
    let project = ProjectId::from_uuid(Uuid::from_u128(906));
    let scope = WorkspaceScope::Project(project);
    api.request_workspace_tree(scope, None, false);
    let request = api.drain_workspace_tree_loads().pop().unwrap();
    api.publish_workspace_tree(request, Ok(vec![]));
    let key = crate::files_state::attached_roots_storage_key(project);
    let attached = serde_json::json!({"version":1,"worktrees":[{"absolutePath":live_root}]});
    api.publish_ui_state(serde_json::Map::from_iter([(key.clone(), attached)]));
    let assert_roots = |expected: usize| {
        let inner = api.inner.lock().unwrap();
        let WorkspaceTreeState::Ready(tree) = &inner.workspace.workspace_trees[&scope] else {
            panic!("ready tree")
        };
        assert_eq!(tree.attached_roots.len(), expected);
    };
    assert_roots(1);
    api.request_workspace_tree(scope, None, true);
    let request = api.drain_workspace_tree_loads().pop().unwrap();
    api.publish_workspace_tree(request, Ok(vec![]));
    assert_roots(1);
    // A GET started before a native attach write must not erase the new root.
    api.set_ui_value(
        key,
        Some(serde_json::json!({"version":1,"worktrees":[{"absolutePath":native_root}]})),
    );
    api.publish_ui_state(serde_json::Map::new());
    assert_roots(1);
    assert_eq!(
        api.inner.lock().unwrap().workspace.attached_workspace_roots[&scope][0].absolute_path,
        native_root.to_str().unwrap()
    );
    let (revision, patch) = api.take_ui_write_batch();
    api.commit_ui_writes(revision, &patch);
    api.ui_state_flushed(revision, Ok(()));
    api.publish_ui_state(serde_json::Map::new());
    assert_roots(0);
}

#[test]
fn a_server_refresh_preserves_edits_already_taken_by_the_writer() {
    let (api, mut feeds) = SharedApiState::new();
    api.publish_ui_state(Map::from_iter([(
        "draft".into(),
        Value::String("server".into()),
    )]));
    api.set_ui_value("draft".into(), Some(Value::String("local".into())));
    let _in_flight = api.take_ui_write_batch().1;
    api.publish_ui_state(Map::from_iter([(
        "draft".into(),
        Value::String("old read".into()),
    )]));
    let feed = feeds.take().unwrap();
    assert_eq!(
        feed.ui_state.unwrap()["draft"],
        Some(Value::String("local".into()))
    );
}

#[test]
fn a_failed_file_write_is_a_flush_error() {
    let (api, _feeds) = SharedApiState::new();
    api.request_workspace_file_operation(file_write_operation(
        ProjectId::from_uuid(Uuid::from_u128(97)),
        "failed.md",
    ));
    let mut flushed = api.flush_writes();
    api.ui_state_flushed(api.ui_write_revision(), Ok(()));
    let request = api.drain_workspace_file_operations().pop().unwrap();
    api.publish_workspace_file_operation(request, Err("disk full".into()));
    assert!(
        format!("{:?}", flushed.try_recv()).contains("disk full"),
        "settling a failed attempt is not persistence success"
    );
}

#[test]
fn a_failed_ui_write_is_reported_and_retried_after_its_owner_closes() {
    use super::scripted_transport::ScriptedTransport;
    let mut runtime = rt::testing::TestRuntime::new();
    let transport = ScriptedTransport::new();
    *transport.reply.borrow_mut() = Some(ui_core::host::Response {
        status: 503,
        content_type: None,
        revision: None,
        body: b"offline".to_vec(),
    });
    let (api, _feeds) = SharedApiState::new();
    api.set_ui_value("draft".into(), Some(Value::String("keep me".into())));
    let mut first_flush = api.flush_writes();
    let owner = ui_state_writer::start(backend::Backend::new(transport.clone()), api.clone());
    runtime.settle();
    let failed = first_flush.try_recv().unwrap().unwrap().unwrap_err();
    assert_eq!(failed.ui_revision, 1);
    assert!(failed.errors.join(" ").contains("503"));
    assert!(api.has_pending_ui_writes());
    assert_eq!(api.ui_write_error(), Some(failed));
    *transport.reply.borrow_mut() = Some(ui_core::host::Response {
        status: 200,
        content_type: None,
        revision: None,
        body: serde_json::to_vec(&written("db", "one", "two")).unwrap(),
    });
    let mut retry_flush = api.flush_writes();
    drop(owner);
    runtime.settle();
    assert_eq!(
        retry_flush
            .try_recv()
            .unwrap()
            .unwrap()
            .unwrap()
            .ui_revision,
        1
    );
    assert!(!api.has_pending_ui_writes());
    assert_eq!(api.ui_write_error(), None);
}

#[test]
fn acknowledging_an_old_batch_preserves_a_newer_local_edit() {
    let (api, _feeds) = SharedApiState::new();
    api.publish_ui_state(Map::new());
    api.set_ui_value("draft".into(), Some(Value::String("old".into())));
    let (revision, patch) = api.take_ui_write_batch();
    api.set_ui_value("draft".into(), Some(Value::String("new".into())));
    api.commit_ui_writes(revision, &patch);
    api.publish_ui_state(Map::from_iter([(
        "draft".into(),
        Value::String("stale".into()),
    )]));
    assert_eq!(
        api.ui_state_snapshot().unwrap()["draft"],
        Value::String("new".into())
    );
}

#[test]
fn driver_generations_share_the_writer_that_still_owns_an_in_flight_request() {
    use super::scripted_transport::ScriptedTransport;
    let mut runtime = rt::testing::TestRuntime::new();
    let first_transport = ScriptedTransport::new();
    let second_transport = ScriptedTransport::new();
    let (api, _feeds) = SharedApiState::new();
    api.set_ui_value("draft".into(), Some(Value::String("pending".into())));
    let first = ui_state_writer::start(backend::Backend::new(first_transport.clone()), api.clone());
    runtime.settle();
    assert!(!first_transport.requests.borrow().is_empty());
    drop(first);
    let second = ui_state_writer::start(backend::Backend::new(second_transport.clone()), api);
    runtime.settle();
    assert!(
        second_transport.requests.borrow().is_empty(),
        "a replacement driver must reuse the surviving writer"
    );
    drop(second);
}
