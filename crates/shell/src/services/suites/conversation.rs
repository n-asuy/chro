//! Prompt dispatch, session queues, run logs, conversation history and previews.

use super::*;

fn run_record(
    id: u128,
    task_id: TaskId,
    status: backend_protocol::RunStatus,
    seconds: i64,
) -> backend_protocol::Run {
    let timestamp = chrono::Utc.timestamp_opt(seconds, 0).unwrap();
    backend_protocol::Run {
        id: RunId::from_uuid(Uuid::from_u128(id)),
        slug: None,
        task_id,
        execution_mode: backend_protocol::ExecutionMode::Local,
        status,
        run_reason: None,
        executor_action: None,
        executor_action_type: None,
        exit_code: None,
        dropped: false,
        before_head_commit: None,
        after_head_commit: None,
        branch_name: None,
        target_branch: None,
        container_ref: None,
        workspace_path: None,
        executor_label: None,
        resume_session_id: None,
        worktree_deleted: false,
        executor_job_id: None,
        s3_prefix: None,
        logs_uri: None,
        summary_uri: None,
        diffs_prefix: None,
        logs_retrieval_failed: false,
        started_at: None,
        completed_at: None,
        created_at: timestamp,
        updated_at: timestamp,
        failure: None,
    }
}

#[test]
fn session_queue_lists_in_turn_order_and_withdrawals_are_one_shot() {
    let api = SharedApiState::new();
    let task_id = TaskId::from_uuid(Uuid::from_u128(40));
    let item = |id: u128, seq: i64| backend_protocol::SessionQueueItem {
        id: Uuid::from_u128(id),
        task_id,
        prompt: format!("prompt {id}"),
        seq,
        created_at: chrono::DateTime::UNIX_EPOCH,
    };

    // A message moved to the front sorts ahead of what arrived before it.
    api.publish_session_queue(task_id, vec![item(1, 1), item(2, 2), item(3, -1)]);
    let order: Vec<_> = api
        .session_queue(task_id)
        .into_iter()
        .map(|item| item.id.as_u128())
        .collect();
    assert_eq!(order, [3, 1, 2]);
    assert!(api
        .session_queue(TaskId::from_uuid(Uuid::from_u128(41)))
        .is_empty());

    api.request_queue_withdrawal(task_id, Uuid::from_u128(1));
    assert_eq!(
        api.drain_queue_withdrawals(),
        [(task_id, Uuid::from_u128(1))]
    );
    assert!(api.drain_queue_withdrawals().is_empty());
}

#[test]
fn queued_prompt_keeps_its_submit_time_destination() {
    let api = SharedApiState::new();
    let origin = Uuid::new_v4();
    let target = TaskId::from_uuid(Uuid::new_v4());
    let later_selection = TaskId::from_uuid(Uuid::new_v4());

    api.enqueue_prompt(QueuedPrompt {
        origin_tab: Some(origin),
        task_id: Some(target),
        project_id: None,
        project_path: None,
        title: "first".into(),
        prompt: "first".into(),
        context_refs: Vec::new(),
        selected_skill_ids: Vec::new(),
        image_ids: None,
        mode: backend_protocol::TaskMessageMode::Auto,
        executor_profile_id: None,
        use_worktree: None,
        target_branch: None,
        execution_location: None,
    });
    api.select_task(later_selection);

    assert_eq!(
        api.drain_prompts(),
        vec![QueuedPrompt {
            origin_tab: Some(origin),
            task_id: Some(target),
            project_id: None,
            project_path: None,
            title: "first".into(),
            prompt: "first".into(),
            context_refs: Vec::new(),
            selected_skill_ids: Vec::new(),
            image_ids: None,
            mode: backend_protocol::TaskMessageMode::Auto,
            executor_profile_id: None,
            use_worktree: None,
            target_branch: None,
            execution_location: None,
        }]
    );
}

#[test]
fn prompt_message_request_keeps_structured_context_and_skills() {
    let task_id = "bd7a332a-897c-4f4c-9f4b-b477c9bcf808";
    let context_ref = ContextRefRequest {
        kind: "session".into(),
        task_id: Some(task_id.into()),
        target_task_id: None,
        session_id: None,
        target_session_id: None,
        path: None,
        branch: Some("feature/x".into()),
        mode: Some("transcript".into()),
        label: None,
        metadata: None,
    };
    let profile = ExecutorProfileId {
        executor: backend_protocol::BaseCodingAgent::Codex,
        variant: Some("DEFAULT".into()),
        model: Some("gpt-5.6-terra".into()),
        reasoning_effort: Some(backend_protocol::ReasoningEffort::High),
        speed: None,
    };
    let body = session_driver::prompt_message_request(RunPromptRequest {
        prompt: "<context>ref</context>\nship it".into(),
        context_refs: vec![context_ref.clone()],
        selected_skill_ids: vec!["skill:release".into()],
        image_ids: Some(vec![Uuid::nil()]),
        mode: backend_protocol::TaskMessageMode::New,
        executor_profile_id: Some(profile.clone()),
        use_worktree: Some(true),
        target_branch: Some("main".into()),
        execution_location: None,
    });
    assert_eq!(body.prompt, "<context>ref</context>\nship it");
    assert_eq!(body.context_refs, [context_ref]);
    assert_eq!(body.selected_skill_ids, ["skill:release"]);
    assert_eq!(body.image_ids, Some(vec![Uuid::nil()]));
    assert_eq!(body.mode, backend_protocol::TaskMessageMode::New);
    assert_eq!(
        body.executor_profile_id,
        Some(serde_json::to_value(profile).unwrap())
    );
    assert_eq!(body.use_worktree, Some(true));
    assert_eq!(body.target_branch.as_deref(), Some("main"));
}

#[test]
fn blank_session_prompt_keeps_its_project_destination() {
    let api = SharedApiState::new();
    let origin = Uuid::new_v4();
    let project_id = ProjectId::from_uuid(Uuid::new_v4());
    api.enqueue_prompt(QueuedPrompt {
        origin_tab: Some(origin),
        task_id: None,
        project_id: Some(project_id),
        project_path: Some("/ignored-when-id-is-known".into()),
        title: "project task".into(),
        prompt: "project task".into(),
        context_refs: Vec::new(),
        selected_skill_ids: Vec::new(),
        image_ids: None,
        mode: backend_protocol::TaskMessageMode::New,
        executor_profile_id: None,
        use_worktree: None,
        target_branch: None,
        execution_location: None,
    });

    assert_eq!(
        api.drain_prompts(),
        vec![QueuedPrompt {
            origin_tab: Some(origin),
            task_id: None,
            project_id: Some(project_id),
            project_path: Some("/ignored-when-id-is-known".into()),
            title: "project task".into(),
            prompt: "project task".into(),
            context_refs: Vec::new(),
            selected_skill_ids: Vec::new(),
            image_ids: None,
            mode: backend_protocol::TaskMessageMode::New,
            executor_profile_id: None,
            use_worktree: None,
            target_branch: None,
            execution_location: None,
        }]
    );
}

#[test]
fn task_promotion_is_delivered_exactly_once() {
    let api = SharedApiState::new();
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    let project_id = ProjectId::from_uuid(Uuid::new_v4());
    let timestamp = Utc.with_ymd_and_hms(2026, 8, 1, 0, 0, 0).unwrap();
    let promotion = TaskPromotion {
        origin_tab: Uuid::new_v4(),
        task: backend_protocol::Task {
            id: task_id,
            slug: None,
            project_id,
            parent_task_id: None,
            title: "Bound task".into(),
            description: None,
            status: backend_protocol::TaskStatus::Pending,
            due_at: None,
            branch: None,
            worktree_path: None,
            home_dir: None,
            icon: None,
            archived_at: None,
            worktree_deleted: false,
            active_session_id: None,
            awaiting_input: false,
            created_at: timestamp,
            updated_at: timestamp,
            sort_order: 0,
            last_executor: None,
            last_summary: None,
            forked_from_title: None,
            delegated_from_title: None,
            delegated_from_id: None,
            note: None,
            merge_state: None,
            archive_reason: None,
        },
    };
    api.publish_task_promotion(promotion.clone());

    let first = api
        .ui_feed_if_newer(0)
        .expect("promotion increments revision");
    assert_eq!(first.task_promotions, vec![promotion]);
    assert!(api.ui_feed_if_newer(first.revision).is_none());

    api.publish_backend(backend_tick(1));
    let second = api
        .ui_feed_if_newer(first.revision)
        .expect("backend update increments revision");
    assert!(second.task_promotions.is_empty());
}

#[test]
fn split_pane_conversations_are_coalesced_and_retained_by_task() {
    fn entries(run: Uuid, content: &str) -> Vec<DisplayEntry> {
        backend_protocol::display_entries_from_log_document(
            backend_protocol::RunId::from_uuid(run),
            &[serde_json::json!({
                "type": "NORMALIZED_ENTRY",
                "content": {"type": {"type": "assistant_message"}, "content": content}
            })],
        )
    }

    let api = SharedApiState::new();
    let first = TaskId::from_uuid(Uuid::new_v4());
    let second = TaskId::from_uuid(Uuid::new_v4());
    api.select_task(first);
    api.select_task(second);
    api.select_task(first);
    assert_eq!(api.drain_open_tasks(), vec![first, second]);

    let first_run = Uuid::new_v4();
    let second_run = Uuid::new_v4();
    let created_at = Utc.timestamp_opt(1, 0).single().unwrap();
    let first_entries = entries(first_run, "first pane");
    let second_entries = entries(second_run, "second pane");
    api.publish_run_conversation(
        first,
        backend_protocol::RunId::from_uuid(first_run),
        created_at,
        first_entries.clone(),
    );
    api.publish_run_conversation(
        second,
        backend_protocol::RunId::from_uuid(second_run),
        created_at,
        second_entries.clone(),
    );

    let feed = api
        .ui_feed_if_newer(0)
        .expect("conversation updates revise feed");
    assert_eq!(*feed.conversation_entries[&first], first_entries);
    assert_eq!(*feed.conversation_entries[&second], second_entries);

    let replacement = entries(first_run, "only first changed");
    api.publish_run_conversation(
        first,
        backend_protocol::RunId::from_uuid(first_run),
        created_at,
        replacement.clone(),
    );
    let delta = api
        .ui_feed_if_newer(feed.revision)
        .expect("one conversation changed");
    assert_eq!(delta.conversation_entries.len(), 1);
    assert_eq!(*delta.conversation_entries[&first], replacement);
    assert!(!delta.conversation_entries.contains_key(&second));
}

#[test]
fn task_reference_refreshes_coalesce_and_publish_loading_ready_states() {
    let api = SharedApiState::new();
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    api.request_task_references(task_id);
    api.request_task_references(task_id);
    assert_eq!(api.drain_task_reference_refreshes(), vec![task_id]);
    assert!(api.drain_task_reference_refreshes().is_empty());

    let loading = api.ui_feed_if_newer(0).unwrap();
    assert_eq!(
        loading.task_references.get(&task_id),
        Some(&TaskReferencesState::Loading(None))
    );
    api.publish_task_references(
        task_id,
        TaskReferencesState::Ready(TaskReferenceLists {
            outgoing: Vec::new(),
            incoming: Vec::new(),
        }),
    );
    let ready = api.ui_feed_if_newer(loading.revision).unwrap();
    assert!(matches!(
        ready.task_references.get(&task_id),
        Some(TaskReferencesState::Ready(TaskReferenceLists { outgoing, incoming }))
            if outgoing.is_empty() && incoming.is_empty()
    ));

    api.request_task_references(task_id);
    let refreshing = api.ui_feed_if_newer(ready.revision).unwrap();
    assert!(matches!(
        refreshing.task_references.get(&task_id),
        Some(TaskReferencesState::Loading(Some(TaskReferenceLists {
            outgoing,
            incoming,
        }))) if outgoing.is_empty() && incoming.is_empty()
    ));
    api.publish_task_references_failed(task_id, "offline".into());
    assert!(matches!(
        api.ui_feed_if_newer(refreshing.revision)
            .unwrap()
            .task_references
            .get(&task_id),
        Some(TaskReferencesState::Failed {
            last_good: Some(TaskReferenceLists { outgoing, incoming }),
            error,
        }) if outgoing.is_empty() && incoming.is_empty() && error == "offline"
    ));
}

#[test]
fn lossless_conversation_retains_every_run_and_flattens_in_server_time_order() {
    let api = SharedApiState::new();
    let task_id = TaskId::from_uuid(Uuid::from_u128(10));
    let old_run = RunId::from_uuid(Uuid::from_u128(11));
    let new_run = RunId::from_uuid(Uuid::from_u128(12));
    let row = |run_id, content: &str| {
        backend_protocol::display_entries_from_log_document(
            run_id,
            &[serde_json::json!({
                "type": "NORMALIZED_ENTRY",
                "content": {
                    "type": {"type": "assistant_message"},
                    "content": content
                }
            })],
        )
    };
    api.publish_run_conversation(
        task_id,
        new_run,
        chrono::Utc.timestamp_opt(20, 0).unwrap(),
        row(new_run, "new"),
    );
    api.publish_run_conversation(
        task_id,
        old_run,
        chrono::Utc.timestamp_opt(10, 0).unwrap(),
        row(old_run, "old"),
    );
    let feed = api.ui_feed_if_newer(0).expect("run updates revise feed");
    let content = feed.conversation_entries[&task_id]
        .iter()
        .filter_map(backend_protocol::DisplayEntry::normalized)
        .map(|entry| entry.content.as_str())
        .collect::<Vec<_>>();
    assert_eq!(content, vec!["old", "new"]);

    api.publish_run_conversation(
        task_id,
        new_run,
        chrono::Utc.timestamp_opt(20, 0).unwrap(),
        row(new_run, "newer patch"),
    );
    let feed = api
        .ui_feed_if_newer(feed.revision)
        .expect("patch revises feed");
    let content = feed.conversation_entries[&task_id]
        .iter()
        .filter_map(backend_protocol::DisplayEntry::normalized)
        .map(|entry| entry.content.as_str())
        .collect::<Vec<_>>();
    assert_eq!(content, vec!["old", "newer patch"]);
}

/// A long session streams its live turn while hundreds of earlier runs stay
/// loaded. Each live patch must hand the UI the earlier runs' entries as
/// they were, not a fresh deep copy of the whole transcript.
#[test]
fn a_live_patch_shares_every_other_runs_entries_with_the_previous_feed() {
    let api = SharedApiState::new();
    let task_id = TaskId::from_uuid(Uuid::from_u128(20));
    let earlier_run = RunId::from_uuid(Uuid::from_u128(21));
    let live_run = RunId::from_uuid(Uuid::from_u128(22));
    let row = |run_id, content: &str| {
        backend_protocol::display_entries_from_log_document(
            run_id,
            &[serde_json::json!({
                "type": "NORMALIZED_ENTRY",
                "content": {"type": {"type": "assistant_message"}, "content": content}
            })],
        )
    };
    api.publish_historic_run_conversation(
        task_id,
        earlier_run,
        chrono::Utc.timestamp_opt(10, 0).unwrap(),
        row(earlier_run, "earlier"),
    );
    api.publish_run_conversation(
        task_id,
        live_run,
        chrono::Utc.timestamp_opt(20, 0).unwrap(),
        row(live_run, "live 1"),
    );
    let before = api.ui_feed_if_newer(0).expect("runs revise the feed");

    api.publish_run_conversation(
        task_id,
        live_run,
        chrono::Utc.timestamp_opt(20, 0).unwrap(),
        row(live_run, "live 2"),
    );
    let after = api
        .ui_feed_if_newer(before.revision)
        .expect("the live patch revises the feed");

    let (earlier_before, earlier_after) = (
        &before.conversation_entries[&task_id][0],
        &after.conversation_entries[&task_id][0],
    );
    assert_eq!(earlier_after.run_id, earlier_run);
    assert!(Arc::ptr_eq(&earlier_before.kind, &earlier_after.kind));
    assert!(Arc::ptr_eq(&earlier_before.wire, &earlier_after.wire));
}

/// Every UI feed carries the run lists of the open sessions. A session with
/// over a thousand runs must not have its list copied into each feed.
#[test]
fn unchanged_run_lists_are_shared_between_feeds() {
    let api = SharedApiState::new();
    let task_id = TaskId::from_uuid(Uuid::from_u128(30));
    api.publish_task_runs(
        task_id,
        (1..=3)
            .map(|id| {
                run_record(
                    id,
                    task_id,
                    backend_protocol::RunStatus::Completed,
                    id as i64,
                )
            })
            .collect(),
    );
    let first = api.ui_feed_if_newer(0).expect("runs revise the feed");
    api.publish_conversation_stream(task_id, ConversationStreamState::Ready);
    let second = api
        .ui_feed_if_newer(first.revision)
        .expect("an unrelated change revises the feed");
    assert!(Arc::ptr_eq(
        &first.task_runs[&task_id].runs,
        &second.task_runs[&task_id].runs
    ));
}

#[test]
fn empty_historic_replay_does_not_erase_live_entries() {
    let api = SharedApiState::new();
    let task_id = TaskId::from_uuid(Uuid::from_u128(13));
    let run_id = RunId::from_uuid(Uuid::from_u128(14));
    let created_at = chrono::Utc.timestamp_opt(20, 0).unwrap();
    let live_entries = backend_protocol::display_entries_from_log_document(
        run_id,
        &[serde_json::json!({
            "type": "NORMALIZED_ENTRY",
            "content": {
                "type": {"type": "assistant_message"},
                "content": "live answer"
            }
        })],
    );
    api.publish_run_conversation(task_id, run_id, created_at, live_entries);

    api.publish_historic_run_conversation(task_id, run_id, created_at, Vec::new());

    let feed = api.ui_feed_if_newer(0).expect("live entry remains visible");
    let content = feed.conversation_entries[&task_id]
        .iter()
        .filter_map(backend_protocol::DisplayEntry::normalized)
        .map(|entry| entry.content.as_str())
        .collect::<Vec<_>>();
    assert_eq!(content, vec!["live answer"]);
}

#[test]
fn live_log_ownership_survives_terminal_db_state_and_is_run_scoped() {
    let api = SharedApiState::new();
    let task_id = TaskId::from_uuid(Uuid::from_u128(20));
    let old_run = RunId::from_uuid(Uuid::from_u128(21));
    let new_run = RunId::from_uuid(Uuid::from_u128(22));

    api.publish_streaming_run(task_id, old_run);
    api.publish_run_conversation(
        task_id,
        old_run,
        chrono::Utc.timestamp_opt(10, 0).unwrap(),
        Vec::new(),
    );
    let live = api.ui_feed_if_newer(0).expect("live socket revises feed");
    assert_eq!(live.streaming_run_ids.get(&task_id), Some(&old_run));
    assert!(live.conversation_entries[&task_id]
        .last()
        .is_some_and(backend_protocol::DisplayEntry::is_loading));

    // A newer socket takes ownership. A late finish from the old one may
    // not clear that ownership or the UI will desync again.
    api.publish_streaming_run(task_id, new_run);
    api.finish_streaming_run(task_id, old_run);
    let replaced = api
        .ui_feed_if_newer(live.revision)
        .expect("new socket revises feed");
    assert_eq!(replaced.streaming_run_ids.get(&task_id), Some(&new_run));

    api.finish_streaming_run(task_id, new_run);
    let finished = api
        .ui_feed_if_newer(replaced.revision)
        .expect("owning socket finish revises feed");
    assert!(!finished.streaming_run_ids.contains_key(&task_id));
}

#[test]
fn run_log_disconnect_ends_the_follower_without_a_finished_event() {
    block_on_services(async {
        let api = SharedApiState::new();
        let task_id = TaskId::from_uuid(Uuid::from_u128(23));
        let run_id = RunId::from_uuid(Uuid::from_u128(24));
        let (sender, receiver) = crate::services::rt::sync::mpsc::unbounded_channel();
        api.publish_streaming_run(task_id, run_id);
        sender
            .send(StreamEvent::Disconnected("socket closed".into()))
            .unwrap();

        ::tokio::time::timeout(
            Duration::from_secs(1),
            session_driver::consume_run_log_stream(
                receiver,
                api.clone(),
                task_id,
                run_id,
                chrono::Utc.timestamp_opt(10, 0).unwrap(),
            ),
        )
        .await
        .expect("run-log consumer must stop while the sender remains open");

        let feed = api
            .ui_feed_if_newer(0)
            .expect("disconnect revises the feed");
        assert!(!feed.streaming_run_ids.contains_key(&task_id));
        assert_eq!(
            feed.conversation_streams.get(&task_id),
            Some(&ConversationStreamState::Error("socket closed".into()))
        );
    });
}

#[test]
fn live_run_documents_commit_at_presentation_cadence() {
    let runtime = ::tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .expect("test runtime");
    ::tokio::task::LocalSet::new().block_on(&runtime, async {
        let _drivers = crate::services::rt::testing::install_tokio();
        let api = SharedApiState::new();
        let task_id = TaskId::from_uuid(Uuid::from_u128(25));
        let run_id = RunId::from_uuid(Uuid::from_u128(26));
        let document = |content: &str| {
            backend_protocol::PatchDocument::with_root(serde_json::json!({
                "entries": [{
                    "type": "NORMALIZED_ENTRY",
                    "content": {
                        "type": {"type": "assistant_message"},
                        "content": content
                    }
                }],
                "approvals": []
            }))
        };
        let (sender, receiver) = crate::services::rt::sync::mpsc::unbounded_channel();
        api.publish_streaming_run(task_id, run_id);
        let consumer_api = api.clone();
        let consumer = ::tokio::task::spawn_local(async move {
            session_driver::consume_run_log_stream(
                receiver,
                consumer_api,
                task_id,
                run_id,
                chrono::Utc.timestamp_opt(10, 0).unwrap(),
            )
            .await;
        });

        sender
            .send(StreamEvent::Snapshot(document("first")))
            .unwrap();
        sender
            .send(StreamEvent::Update(document("second")))
            .unwrap();
        // Let the consumer receive both documents and register its timer
        // before advancing the virtual clock. Host load cannot move the
        // publication deadline relative to the assertions.
        ::tokio::task::yield_now().await;
        ::tokio::time::advance(Duration::from_millis(40)).await;
        ::tokio::task::yield_now().await;
        let early = api
            .ui_feed_if_newer(0)
            .expect("stream readiness revises the feed immediately");
        assert!(
            early
                .conversation_entries
                .get(&task_id)
                .into_iter()
                .flat_map(|entries| entries.iter())
                .all(|entry| entry.normalized().is_none()),
            "token patches must wait for the presentation commit"
        );

        ::tokio::time::advance(Duration::from_millis(140)).await;
        ::tokio::task::yield_now().await;
        let committed = api
            .ui_feed_if_newer(early.revision)
            .expect("the commit deadline publishes the latest document");
        let content = committed.conversation_entries[&task_id]
            .iter()
            .filter_map(backend_protocol::DisplayEntry::normalized)
            .map(|entry| entry.content.as_str())
            .filter(|content| !content.is_empty())
            .collect::<Vec<_>>();
        assert_eq!(content, ["second"]);

        sender.send(StreamEvent::Finished).unwrap();
        ::tokio::time::timeout(Duration::from_secs(1), consumer)
            .await
            .expect("consumer finishes")
            .expect("consumer task succeeds");
    });
}

#[test]
fn historic_conversation_reservations_follow_cumulative_three_run_pages() {
    let api = SharedApiState::new();
    let task_id = TaskId::from_uuid(Uuid::from_u128(99));
    api.select_task(task_id);
    api.publish_task_runs(
        task_id,
        vec![
            run_record(1, task_id, backend_protocol::RunStatus::Completed, 1),
            run_record(2, task_id, backend_protocol::RunStatus::Completed, 2),
            run_record(3, task_id, backend_protocol::RunStatus::Completed, 3),
            run_record(4, task_id, backend_protocol::RunStatus::Completed, 4),
            run_record(5, task_id, backend_protocol::RunStatus::Completed, 5),
            run_record(6, task_id, backend_protocol::RunStatus::Running, 6),
        ],
    );
    assert!(api.conversation_history_initial_loading(task_id));
    let first = api.reserve_conversation_history(task_id);
    assert!(api.conversation_history_progress(task_id).1);
    assert_eq!(
        first.iter().map(|run| run.id).collect::<Vec<_>>(),
        vec![
            RunId::from_uuid(Uuid::from_u128(5)),
            RunId::from_uuid(Uuid::from_u128(4)),
            RunId::from_uuid(Uuid::from_u128(3)),
        ]
    );
    assert!(api.reserve_conversation_history(task_id).is_empty());
    for run in first {
        api.finish_conversation_history_run(run.id);
    }
    assert!(!api.conversation_history_initial_loading(task_id));
    assert_eq!(api.conversation_history_progress(task_id), (2, false));
    // Re-evaluating an unchanged task-runs snapshot must not eagerly walk
    // into the next page.
    assert!(api.reserve_conversation_history(task_id).is_empty());

    api.request_fork_history(task_id, Some(RunId::from_uuid(Uuid::from_u128(1))));
    let inherited = api.reserve_conversation_history(task_id);
    assert_eq!(
        inherited.iter().map(|run| run.id).collect::<Vec<_>>(),
        [RunId::from_uuid(Uuid::from_u128(1))]
    );
    api.fail_conversation_history_run(inherited[0].id);
    api.request_conversation_history_limit(task_id, 6);
    assert_eq!(api.conversation_history_load_requests(), vec![task_id]);
    let second = api.reserve_conversation_history(task_id);
    for run in &second {
        api.fail_conversation_history_run(run.id);
    }
    assert_eq!(api.conversation_history_progress(task_id), (2, false));
    let retried = api.reserve_conversation_history(task_id);
    assert_eq!(
        retried.len(),
        2,
        "a failed replay remains retryable at the same limit"
    );
    assert_eq!(
        second.iter().map(|run| run.id).collect::<Vec<_>>(),
        vec![
            RunId::from_uuid(Uuid::from_u128(2)),
            RunId::from_uuid(Uuid::from_u128(1)),
        ]
    );
}

#[test]
fn preview_requests_coalesce_and_stale_responses_cannot_replace_newer_revisions() {
    let api = SharedApiState::new();
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    let old = TaskPreviewKey {
        task_id,
        updated_at: "old".into(),
        awaiting_input: false,
    };
    let new = TaskPreviewKey {
        task_id,
        updated_at: "new".into(),
        awaiting_input: true,
    };

    api.request_task_preview(old.clone());
    api.request_task_preview(old.clone());
    assert_eq!(api.drain_task_previews(), vec![old.clone()]);

    api.request_task_preview(new.clone());
    assert_eq!(api.drain_task_previews(), vec![new.clone()]);
    let loading = api.ui_feed_if_newer(0).expect("loading revises feed");
    assert_eq!(
        loading.task_previews.get(&task_id),
        Some(&TaskPreview {
            updated_at: "new".into(),
            awaiting_input: true,
            state: TaskPreviewState::Loading,
        })
    );

    api.publish_task_preview(
        old,
        Ok(TaskPreviewContent {
            exchange: TaskLastMessageResponse {
                user: Some("stale".into()),
                assistant: None,
            },
            turns: Vec::new(),
            pending_question: None,
        }),
    );
    assert!(api.ui_feed_if_newer(loading.revision).is_none());

    let exchange = TaskLastMessageResponse {
        user: Some("new user".into()),
        assistant: Some("new assistant".into()),
    };
    let content = TaskPreviewContent {
        exchange,
        turns: Vec::new(),
        pending_question: Some("Which option?".into()),
    };
    api.publish_task_preview(new, Ok(content.clone()));
    let ready = api
        .ui_feed_if_newer(loading.revision)
        .expect("current response revises feed");
    assert_eq!(
        ready.task_previews.get(&task_id),
        Some(&TaskPreview {
            updated_at: "new".into(),
            awaiting_input: true,
            state: TaskPreviewState::Ready(content),
        })
    );
}

#[test]
fn pending_preview_extracts_first_nonempty_ask_user_question() {
    let response: backend_protocol::TaskPendingQuestionResponse =
        serde_json::from_value(serde_json::json!({
            "approval": {
                "id": "approval",
                "task_run_id": "6b7248a4-d95a-43e6-8206-e3a14daac4d8",
                "tool_name": "AskUserQuestion",
                "tool_input": {
                    "questions": [
                        { "question": "   " },
                        { "question": "  Which option?  " },
                        { "question": "Ignored" }
                    ]
                },
                "created_at": "2026-08-01T00:00:00Z",
                "timeout_at": "2026-08-01T00:05:00Z"
            }
        }))
        .expect("valid pending-question response");
    assert_eq!(
        session_driver::extract_pending_question(&response).as_deref(),
        Some("Which option?")
    );

    let mut non_question = response;
    non_question.approval.as_mut().unwrap().tool_name = "Bash".into();
    assert_eq!(
        session_driver::extract_pending_question(&non_question),
        None
    );
}

#[test]
fn task_run_feed_distinguishes_loading_from_a_loaded_empty_snapshot() {
    let api = SharedApiState::new();
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    api.publish_task_runs_loading(task_id);
    let loading = api.ui_feed_if_newer(0).unwrap();
    assert_eq!(
        loading.task_runs.get(&task_id),
        Some(&TaskRunsState {
            loading: true,
            runs: Arc::default(),
        })
    );

    api.publish_task_runs(task_id, Vec::new());
    let loaded = api.ui_feed_if_newer(loading.revision).unwrap();
    assert_eq!(
        loaded.task_runs.get(&task_id),
        Some(&TaskRunsState {
            loading: false,
            runs: Arc::default(),
        })
    );
}

#[test]
fn conversation_stream_state_surfaces_loading_failure_and_recovery() {
    let api = SharedApiState::new();
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    api.select_task(task_id);
    let loading = api.ui_feed_if_newer(0).unwrap();
    assert_eq!(
        loading.conversation_streams.get(&task_id),
        Some(&ConversationStreamState::Loading)
    );

    api.publish_conversation_stream(
        task_id,
        ConversationStreamState::Error("Stream connect timed out".into()),
    );
    let failed = api.ui_feed_if_newer(loading.revision).unwrap();
    assert_eq!(
        failed.conversation_streams.get(&task_id),
        Some(&ConversationStreamState::Error(
            "Stream connect timed out".into()
        ))
    );

    api.publish_conversation_stream(task_id, ConversationStreamState::Ready);
    let recovered = api.ui_feed_if_newer(failed.revision).unwrap();
    assert_eq!(
        recovered.conversation_streams.get(&task_id),
        Some(&ConversationStreamState::Ready)
    );
}

#[test]
fn create_window_cancel_is_lossless_on_both_sides_of_send_resolution() {
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    let run_id = RunId::from_uuid(Uuid::new_v4());

    let before = SharedApiState::new();
    let before_tab = Uuid::new_v4();
    before.request_prompt_cancel(PromptCancelRequest {
        origin_tab: before_tab,
        task_id: None,
        run_id: None,
    });
    assert!(before.resolve_prompt_run(Some(before_tab), task_id, run_id));

    let after = SharedApiState::new();
    let after_tab = Uuid::new_v4();
    assert!(!after.resolve_prompt_run(Some(after_tab), task_id, run_id));
    after.request_prompt_cancel(PromptCancelRequest {
        origin_tab: after_tab,
        task_id: None,
        run_id: None,
    });
    assert_eq!(
        after.drain_prompt_cancels(),
        vec![PromptCancelRequest {
            origin_tab: after_tab,
            task_id: Some(task_id),
            run_id: Some(run_id),
        }]
    );
}

#[test]
fn task_draft_stream_projection_filters_sorts_and_retains_last_good_data() {
    let project_id = ProjectId::from_uuid(Uuid::from_u128(101));
    let other_project_id = ProjectId::from_uuid(Uuid::from_u128(102));
    let task_id = TaskId::from_uuid(Uuid::from_u128(103));
    let event = |id: u128, project: ProjectId, prompt: &str, updated_at: &str| {
        serde_json::json!({
            "id": Uuid::from_u128(id),
            "task_id": task_id,
            "retry_task_run_id": null,
            "draft_type": "follow_up",
            "prompt": prompt,
            "image_ids": null,
            "queued": true,
            "sending": false,
            "version": 1,
            "variant": null,
            "created_at": "2026-08-01T00:00:00Z",
            "updated_at": updated_at,
            "project_id": project,
        })
    };
    let mut document =
        backend_protocol::PatchDocument::with_root(serde_json::json!({ "task_drafts": {} }));
    document
        .apply(&serde_json::json!([{
            "op": "replace",
            "path": "/task_drafts",
            "value": {
                "older": event(104, project_id, "older", "2026-08-01T01:00:00Z"),
                "other": event(105, other_project_id, "other project", "2026-08-01T03:00:00Z"),
                "newer": event(106, project_id, "newer", "2026-08-01T02:00:00Z")
            }
        }]))
        .unwrap();

    let drafts = session_driver::task_drafts_from_document(&document, project_id);
    assert_eq!(
        drafts
            .iter()
            .filter_map(|draft| draft.prompt.as_deref())
            .collect::<Vec<_>>(),
        ["newer", "older"]
    );

    let api = SharedApiState::new();
    api.publish_task_drafts(project_id, TaskDraftsState::Ready(drafts.clone()));
    api.publish_task_drafts(
        project_id,
        TaskDraftsState::Disconnected {
            last_good: drafts.clone(),
            error: "stream closed".into(),
        },
    );
    assert!(matches!(
        api.task_drafts_state(project_id),
        Some(TaskDraftsState::Disconnected { last_good, error })
            if last_good == drafts && error == "stream closed"
    ));
}

#[test]
fn a_session_queue_command_reaches_the_driver_and_its_result_the_shell() {
    let api = SharedApiState::new();
    let task_id = TaskId::from_uuid(Uuid::from_u128(71));
    let item_id = Uuid::from_u128(72);
    let command = SessionQueueCommand {
        id: Uuid::from_u128(73),
        task_id,
        action: SessionQueueAction::Edit {
            item_id,
            prompt: "revised".into(),
        },
    };

    api.request_session_queue_command(command.clone());
    assert_eq!(api.drain_session_queue_commands(), vec![command.clone()]);
    assert!(api.drain_session_queue_commands().is_empty());

    let result = SessionQueueCommandResult {
        id: command.id,
        error: Some("the session's queue changed".into()),
    };
    api.publish_session_queue_result(result.clone());
    let feed = api.ui_feed_if_newer(0).unwrap();
    assert_eq!(feed.session_queue_results, vec![result]);
}

#[test]
fn new_session_request_carries_the_first_prompt_and_context_atomically() {
    let request = crate::services::conversation_driver::new_session_request(
        "/tmp/project".into(),
        RunPromptRequest {
            prompt: "First prompt\nDetails".into(),
            context_refs: vec![serde_json::from_value(
                serde_json::json!({"kind": "directory", "path": "src"}),
            )
            .unwrap()],
            selected_skill_ids: vec!["skill".into()],
            image_ids: Some(vec![Uuid::nil()]),
            mode: backend_protocol::TaskMessageMode::New,
            executor_profile_id: None,
            use_worktree: Some(false),
            target_branch: Some("main".into()),
            execution_location: None,
        },
    );
    assert_eq!(request.context_refs.len(), 1);
    assert_eq!(request.context_refs[0].path.as_deref(), Some("src"));
    assert_eq!(request.task_id, None);
    assert_eq!(request.prompt, "First prompt\nDetails");
    assert_eq!(request.workspace_path, "/tmp/project");
    assert_eq!(request.selected_skill_ids, ["skill"]);
    assert_eq!(request.image_ids, Some(vec![Uuid::nil()]));
    assert_eq!(request.force_new_attempt, Some(true));
}

#[test]
fn final_replay_is_reserved_even_before_a_terminal_database_patch() {
    let api = SharedApiState::new();
    let run_id = RunId::from_uuid(Uuid::nil());
    api.finish_conversation_history_run(run_id);
    assert!(api.reserve_final_history_replay(run_id));
    assert!(!api.reserve_final_history_replay(run_id));
}

#[test]
fn clean_empty_history_is_authoritative_but_partial_disconnect_is_retryable() {
    block_on_services(async {
        use crate::services::conversation_driver::consume_historic_run_stream;
        let (tx, rx) = crate::services::rt::sync::mpsc::unbounded_channel();
        tx.send(backend_protocol::StreamEvent::Finished).unwrap();
        assert!(
            consume_historic_run_stream(rx, Duration::from_secs(1), |_| {})
                .await
                .unwrap()
                .is_none()
        );
        let (tx, rx) = crate::services::rt::sync::mpsc::unbounded_channel();
        let document =
            backend_protocol::PatchDocument::with_root(serde_json::json!({"entries": []}));
        tx.send(backend_protocol::StreamEvent::Snapshot(document))
            .unwrap();
        tx.send(backend_protocol::StreamEvent::Disconnected(
            "offline".into(),
        ))
        .unwrap();
        let mut partial = 0;
        let outcome =
            consume_historic_run_stream(rx, Duration::from_secs(1), |_| partial += 1).await;
        assert_eq!(outcome.unwrap_err(), "offline");
        assert_eq!(
            partial, 1,
            "fork origins may paint an incomplete source replay"
        );
    });
}

#[test]
fn ses_30_preview_refetch_keeps_previous_content() {
    let api = SharedApiState::new();
    let mut key = TaskPreviewKey {
        task_id: TaskId(uuid::Uuid::from_u128(30)),
        updated_at: "one".into(),
        awaiting_input: false,
    };
    let content = TaskPreviewContent {
        exchange: TaskLastMessageResponse {
            user: Some("question".into()),
            assistant: Some("answer".into()),
        },
        turns: Vec::new(),
        pending_question: None,
    };
    api.request_task_preview(key.clone());
    api.publish_task_preview(key.clone(), Ok(content.clone()));
    key.updated_at = "two".into();
    api.request_task_preview(key.clone());
    assert_eq!(
        api.inner.lock().unwrap().conversation.task_previews[&key.task_id].state,
        TaskPreviewState::Ready(content)
    );
    assert_eq!(api.drain_task_previews().len(), 1);
}
