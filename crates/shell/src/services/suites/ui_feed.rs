//! UI feed revisions, startup readiness, backend UI state and write flushes.

use super::*;

#[test]
fn startup_metadata_milestones_include_empty_initial_results_once() {
    let metrics = crate::metrics::LaunchMetrics::disabled();
    let api = SharedApiState::new().with_launch_metrics(Some(metrics.clone()));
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
    });
    assert!(metrics.startup_metadata_received());
}

#[test]
fn startup_content_readiness_belongs_to_the_applied_feed_snapshot() {
    let metrics = crate::metrics::LaunchMetrics::disabled();
    let api = SharedApiState::new().with_launch_metrics(Some(metrics.clone()));
    api.mark_launch("projects_received_ms");
    api.publish_projects(Vec::new());
    api.publish_ui_state_envelope(server_contract::UiStateEnvelope {
        database: "isolated-test-database".into(),
        ui_state: serde_json::Map::new(),
    });
    let before_sessions = api.ui_feed_if_newer(0).unwrap();
    assert!(!before_sessions.startup_metadata_received);

    // An authoritative empty task snapshot changes no task payload. It still
    // needs a new feed so the UI can apply the readiness observation.
    api.publish_tasks(Vec::new());
    assert!(metrics.startup_metadata_received());
    assert!(!before_sessions.startup_metadata_received);
    let complete = api
        .ui_feed_if_newer(before_sessions.revision)
        .expect("metadata readiness must wake the UI even for empty results");
    assert!(complete.startup_metadata_received);
    assert_eq!(complete.projects, before_sessions.projects);
    assert_eq!(complete.tasks, before_sessions.tasks);
    assert_eq!(complete.ui_state, before_sessions.ui_state);
}

#[test]
fn startup_readiness_observation_is_inactive_without_launch_metrics() {
    let api = SharedApiState::new();
    api.publish_projects(Vec::new());
    api.publish_tasks(Vec::new());
    api.mark_launch("projects_received_ms");
    assert!(api.ui_feed_if_newer(0).is_none());
    api.publish_ui_state_envelope(server_contract::UiStateEnvelope {
        database: "isolated-test-database".into(),
        ui_state: serde_json::Map::new(),
    });
    assert!(!api.ui_feed_if_newer(0).unwrap().startup_metadata_received);
}

#[test]
fn ui_feed_waiter_wakes_only_after_the_revision_changes() {
    ::tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("test runtime")
        .block_on(async {
            let api = SharedApiState::new();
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

            let feed = api.ui_feed_if_newer(0).expect("changed feed is drainable");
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
    let api = SharedApiState::new();
    api.publish_ui_event(backend_protocol::UiEventPayload {
        kind: backend_protocol::UiEventKind::OpenSettings,
        data: Some(serde_json::json!({"source": "tray"})),
    });
    api.publish_ui_event(backend_protocol::UiEventPayload {
        kind: backend_protocol::UiEventKind::OpenSettings,
        data: Some(serde_json::json!({"source": "cli"})),
    });

    let first = api.ui_feed_if_newer(0).unwrap();
    assert_eq!(first.ui_events.len(), 2);
    assert_eq!(first.ui_events[0].data.as_ref().unwrap()["source"], "tray");
    assert_eq!(first.ui_events[1].data.as_ref().unwrap()["source"], "cli");

    api.publish_ui_event(backend_protocol::UiEventPayload {
        kind: backend_protocol::UiEventKind::OpenSettings,
        data: None,
    });
    let second = api.ui_feed_if_newer(first.revision).unwrap();
    assert_eq!(second.ui_events.len(), 1);
    assert_eq!(second.ui_events[0].data, None);
}

#[test]
fn draft_writes_coalesce_and_retry_never_replaces_a_newer_value() {
    let api = SharedApiState::new();
    api.set_ui_value("draft".into(), Some(Value::String("old".into())));
    api.set_ui_value("draft".into(), Some(Value::String("new".into())));
    let first = api.drain_ui_writes();
    assert_eq!(first.get("draft"), Some(&Value::String("new".into())));

    api.set_ui_value("draft".into(), Some(Value::String("newest".into())));
    api.requeue_ui_writes(first);
    let retried = api.drain_ui_writes();
    assert_eq!(retried.get("draft"), Some(&Value::String("newest".into())));

    let mut loaded = Map::new();
    loaded.insert("draft".into(), Value::String("server".into()));
    api.publish_ui_state(loaded.clone());
    let feed = api
        .ui_feed_if_newer(0)
        .expect("initial ui-state hydration revises the feed");
    assert_eq!(feed.ui_state, Some(loaded));
}

/// A local UI write comes from the shell itself, so it must not wake the
/// feed loop: every keystroke persists the composer draft, and a revision
/// bump here made each character pay for a full snapshot clone and
/// `apply_ui_feed` reconciliation.
#[test]
fn a_local_ui_write_queues_and_mirrors_without_revising_the_feed() {
    let api = SharedApiState::new();
    let mut loaded = Map::new();
    loaded.insert("draft".into(), Value::String("server".into()));
    api.publish_ui_state(loaded);
    let hydrated = api.ui_feed_if_newer(0).expect("hydration revises the feed");

    api.set_ui_value("draft".into(), Some(Value::String("typed".into())));
    assert!(
        api.ui_feed_if_newer(hydrated.revision).is_none(),
        "a shell-authored write must not revise the feed"
    );
    let pending = api.drain_ui_writes();
    assert_eq!(pending.get("draft"), Some(&Value::String("typed".into())));

    // The mirror still protects later snapshots: an unrelated revision must
    // carry the newest local value instead of flashing the stale one back.
    api.set_ui_value("draft".into(), Some(Value::String("typed more".into())));
    api.publish_backend(backend_tick(1));
    let feed = api
        .ui_feed_if_newer(hydrated.revision)
        .expect("an unrelated event still revises the feed");
    assert_eq!(
        feed.ui_state.and_then(|state| state.get("draft").cloned()),
        Some(Value::String("typed more".into()))
    );
}

#[test]
fn a_write_flush_waits_for_queued_saves_and_a_ui_state_pass() {
    let api = SharedApiState::new();
    let project_id = ProjectId::from_uuid(Uuid::from_u128(95));
    api.request_workspace_file_operation(save_operation(project_id, "a.md"));
    api.request_workspace_file_operation(save_operation(project_id, "b.md"));
    let mut flushed = api.flush_writes();

    api.ui_state_flushed();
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
        matches!(flushed.try_recv(), Ok(Some(()))),
        "every save has settled"
    );
}

#[test]
fn a_write_flush_needs_a_ui_state_pass_after_it_was_asked_for() {
    let api = SharedApiState::new();
    api.ui_state_flushed();
    let mut flushed = api.flush_writes();
    assert!(matches!(flushed.try_recv(), Ok(None)));

    api.ui_state_flushed();
    assert!(matches!(flushed.try_recv(), Ok(Some(()))));
}

#[test]
fn a_write_flush_does_not_wait_for_operations_asked_for_after_it() {
    let api = SharedApiState::new();
    let project_id = ProjectId::from_uuid(Uuid::from_u128(96));
    let mut flushed = api.flush_writes();
    api.request_workspace_file_operation(save_operation(project_id, "late.md"));

    api.ui_state_flushed();
    assert!(matches!(flushed.try_recv(), Ok(Some(()))));
}

#[test]
fn ui_envelopes_publish_database_identity_with_the_shared_document() {
    let api = SharedApiState::default();
    assert_eq!(api.ui_database(), None);
    for database in [Some("first"), Some("second"), None] {
        api.publish_ui_state_envelope(server_contract::UiStateEnvelope {
            database: database.unwrap_or_default().to_owned(),
            ui_state: serde_json::Map::new(),
        });
        assert_eq!(api.ui_database(), Some(database.map(str::to_owned)));
    }
}

#[test]
fn smoke_live_ui_state_reconciles_attached_roots_without_relaunch() {
    let temp = tempfile::tempdir().unwrap();
    let live_root = temp.path().join("live-extra");
    let native_root = temp.path().join("native-extra");
    let api = SharedApiState::new();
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
    api.drain_ui_writes();
    api.publish_ui_state(serde_json::Map::new());
    assert_roots(0);
}
