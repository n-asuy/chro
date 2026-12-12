//! Project opening and task status, title and fork requests.

use super::*;

#[test]
fn project_open_paths_coalesce_and_results_are_delivered_once() {
    let (api, mut feeds) = SharedApiState::new();
    api.request_project_open("/repo".into());
    api.request_project_open("/repo".into());
    assert_eq!(api.drain_project_paths(), vec!["/repo"]);

    api.publish_project_open(ProjectOpenResult {
        path: "/repo".into(),
        result: Err("not a repository".into()),
    });
    let first = feeds.take().expect("result revises feed");
    assert_eq!(first.project_open_results.len(), 1);

    api.publish_backend(backend_tick(2));
    let second = feeds.take().expect("backend change revises feed");
    assert!(second.project_open_results.is_empty());
}

#[test]
fn archive_request_keeps_cancel_before_status_intent_and_is_one_shot() {
    let (api, _feeds) = SharedApiState::new();
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    api.request_task_status_change(task_id, backend_protocol::TaskStatus::Cancelled, true);
    assert_eq!(
        api.drain_task_status_changes(),
        vec![PendingTaskStatusChange {
            task_id,
            status: backend_protocol::TaskStatus::Cancelled,
            cancel_active_first: true,
        }]
    );
    assert!(api.drain_task_status_changes().is_empty());
}

#[test]
fn task_title_changes_coalesce_and_results_are_delivered_once() {
    let (api, mut feeds) = SharedApiState::new();
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    api.request_task_title_change(task_id, "old".into());
    api.request_task_title_change(task_id, "new".into());
    assert_eq!(
        api.drain_task_title_changes(),
        vec![(task_id, "new".into())]
    );
    assert!(api.drain_task_title_changes().is_empty());

    api.publish_task_title_result(TaskTitleResult {
        task_id,
        requested_title: "new".into(),
        result: Err("offline".into()),
    });
    let first = feeds.take().expect("title result revises feed");
    assert_eq!(first.task_title_results.len(), 1);
    api.publish_backend(backend_tick(3));
    let second = feeds.take().unwrap();
    assert!(second.task_title_results.is_empty());
}

#[test]
fn task_fork_keeps_workspace_choice_and_delivers_the_new_task_once() {
    let (api, mut feeds) = SharedApiState::new();
    let source_task_id = TaskId::from_uuid(Uuid::new_v4());
    api.request_task_fork(
        source_task_id,
        Some(backend_protocol::ForkWorkspace::NewWorktree),
    );
    assert_eq!(
        api.drain_task_forks(),
        vec![PendingTaskFork {
            source_task_id,
            source_run_id: None,
            workspace: Some(backend_protocol::ForkWorkspace::NewWorktree),
        }]
    );
    assert!(api.drain_task_forks().is_empty());

    let source_run_id = RunId::from_uuid(Uuid::new_v4());
    api.request_run_fork(
        source_task_id,
        source_run_id,
        Some(backend_protocol::ForkWorkspace::Same),
    );
    assert_eq!(
        api.drain_task_forks(),
        vec![PendingTaskFork {
            source_task_id,
            source_run_id: Some(source_run_id),
            workspace: Some(backend_protocol::ForkWorkspace::Same),
        }]
    );
    assert!(api.drain_task_forks().is_empty());

    let response: backend_protocol::ForkResponse = serde_json::from_value(serde_json::json!({
        "task": {
            "id": "7c8359b5-ea6b-44f7-9d2a-c18f1311b72c",
            "slug": "forked-task",
            "project_id": "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111",
            "parent_task_id": source_task_id,
            "title": "Forked task",
            "description": null,
            "status": "pending",
            "due_at": null,
            "branch": null,
            "worktree_path": null,
            "worktree_deleted": false,
            "active_session_id": null,
            "awaiting_input": false,
            "created_at": "2026-08-01T00:00:00Z",
            "updated_at": "2026-08-01T00:00:00Z",
            "sort_order": 0,
            "last_executor": null,
            "last_summary": null,
            "forked_from_title": "Source task",
            "delegated_from_title": null
        },
        "mode": "native"
    }))
    .unwrap();
    let forked_task_id = response.task.id;
    api.publish_task_fork_result(TaskForkResult {
        source_task_id,
        result: Ok(response),
    });
    let first = feeds.take().expect("fork result revises feed");
    assert_eq!(first.task_fork_results.len(), 1);
    assert!(first
        .session
        .tasks
        .iter()
        .flatten()
        .any(|task| task.id == forked_task_id));

    api.publish_backend(backend_tick(4));
    let second = feeds.take().unwrap();
    assert!(second.task_fork_results.is_empty());
}

/// A relative-time boundary reaches the window once, as a signal of its own
/// rather than a copy of the session list.
#[test]
fn a_relative_time_boundary_is_sent_once() {
    let (api, mut feeds) = SharedApiState::new();
    api.publish_relative_times_elapsed();
    let feed = feeds.take().expect("the boundary revises the feed");
    assert!(feed.session.relative_times);
    assert_eq!(
        feed.session,
        SessionFeedDelta {
            relative_times: true,
            ..SessionFeedDelta::default()
        },
        "no session data rides along"
    );
    api.push_api_command(ApiCommand::SetTabTitle {
        tab: uuid::Uuid::from_u128(1),
        title: "Unrelated".into(),
    });
    assert!(!feeds.take().unwrap().session.relative_times);
}
