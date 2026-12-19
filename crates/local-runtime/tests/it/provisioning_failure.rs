//! Provisioning failures must land the run in a terminal state.
//!
//! Regression: a start request that failed (or was cancelled) after the task
//! and run rows existed left the run Pending forever — a zombie session with
//! no executor, no logs, and an in-progress task that survived restarts and
//! rendered as an empty conversation.

use db::models::{TaskContextRefInput, TaskRecord, TaskRun};
use db::types::{RunStatus, TaskStatus};
use local_runtime::{StartExecutionSessionParams, TaskService};
use server_contract::ExecutionLocation;
use uuid::Uuid;

use super::support::git;

#[tokio::test]
async fn failed_provisioning_marks_run_and_task_failed() {
    let _env = super::support::environment().await;
    let temp = tempfile::tempdir().unwrap();
    // Keep config and worktree side effects inside the test sandbox.
    super::support::configure(&temp);

    let repo = temp.path().join("repo");
    super::support::init_repo(&repo);
    std::fs::write(repo.join("README.md"), "hello").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "init"]);

    std::fs::create_dir(repo.join("src")).unwrap();
    let runtime = super::support::bootstrap_runtime(&temp).await;

    // A worktree execution whose base branch does not exist fails during
    // provisioning, after the task and run rows have been created.
    let result = TaskService::new(&runtime)
        .start_execution_session(StartExecutionSessionParams {
            execution_location: None,
            prompt: Some("do something\nPreserve these details".into()),
            workspace_path: repo.clone(),
            resume_session_id: None,
            force_new_attempt: None,
            task_id: None,
            create_task_id: None,
            executor_profile_id: None,
            image_ids: None,
            use_worktree: Some(true),
            target_branch: Some("branch-that-does-not-exist".into()),
            selected_skill_ids: Vec::new(),
            context_refs: vec![TaskContextRefInput {
                kind: "directory".into(),
                target_task_id: None,
                target_session_id: None,
                path: Some("src".into()),
                branch: None,
                mode: None,
                label: None,
                metadata_json: None,
            }],
        })
        .await;
    assert!(result.is_err(), "expected provisioning to fail");

    let pool = runtime.db().pool();
    let run_id: Uuid =
        sqlx::query_scalar("SELECT id FROM task_runs ORDER BY created_at DESC LIMIT 1")
            .fetch_one(pool)
            .await
            .unwrap();
    let run = TaskRun::find_by_id(pool, run_id).await.unwrap().unwrap();
    assert_eq!(
        run.status,
        RunStatus::Failed,
        "a run whose provisioning failed must not stay Pending"
    );
    assert!(run.completed_at.is_some());

    let task = TaskRecord::find_by_id(pool, run.task_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(task.status, TaskStatus::Failed);
    assert_eq!(task.active_session_id, None);
    assert!(!task.awaiting_input);

    // Choosing a location is permanent even if provisioning failed. A retry
    // must not silently move a conversation from this computer into Cloud.
    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM task_runs")
        .fetch_one(pool)
        .await
        .unwrap();
    let moved = TaskService::new(&runtime)
        .start_execution_session(StartExecutionSessionParams {
            execution_location: Some(ExecutionLocation::Cloud),
            prompt: Some("retry elsewhere".into()),
            workspace_path: repo,
            resume_session_id: None,
            force_new_attempt: Some(true),
            task_id: Some(task.id),
            create_task_id: None,
            executor_profile_id: None,
            image_ids: None,
            use_worktree: Some(false),
            target_branch: Some("main".into()),
            selected_skill_ids: vec![],
            context_refs: vec![],
        })
        .await;
    assert!(moved
        .unwrap_err()
        .to_string()
        .contains("execution location cannot change"));
    let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM task_runs")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(before, after);
    assert_eq!(
        task.prompt.as_deref(),
        Some("do something\nPreserve these details")
    );
    assert_eq!(task.description.as_deref(), Some("Preserve these details"));
    assert_eq!(task.home_dir.as_deref(), Some("src"));
}

/// A run that failed before its agent started has no log of its own; the
/// reason chro failed it is the only explanation the user can get, so the
/// conversation must show it, to a reader following the run and to a reader
/// replaying it later.
#[tokio::test]
async fn failed_provisioning_shows_its_reason_in_the_conversation() {
    use futures::StreamExt as _;
    use log_types::{fold_conversation_patches, LogEntry, NormalizedEntryType};

    let _env = super::support::environment().await;
    let temp = tempfile::tempdir().unwrap();
    super::support::configure(&temp);

    let repo = temp.path().join("repo");
    super::support::init_repo(&repo);
    std::fs::write(repo.join("README.md"), "hello").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "init"]);
    let runtime = super::support::bootstrap_runtime(&temp).await;

    let error = TaskService::new(&runtime)
        .start_execution_session(StartExecutionSessionParams {
            execution_location: None,
            prompt: Some("do something".into()),
            workspace_path: repo,
            resume_session_id: None,
            force_new_attempt: None,
            task_id: None,
            create_task_id: None,
            executor_profile_id: None,
            image_ids: None,
            use_worktree: Some(true),
            target_branch: Some("branch-that-does-not-exist".into()),
            selected_skill_ids: Vec::new(),
            context_refs: Vec::new(),
        })
        .await
        .expect_err("expected provisioning to fail");

    let pool = runtime.db().pool();
    let run_id: Uuid =
        sqlx::query_scalar("SELECT id FROM task_runs ORDER BY created_at DESC LIMIT 1")
            .fetch_one(pool)
            .await
            .unwrap();
    let run = TaskRun::find_by_id(pool, run_id).await.unwrap().unwrap();
    assert_eq!(run.failure.as_deref(), Some(error.to_string().as_str()));

    let replayed: Vec<LogEntry> = runtime
        .stream_logs(run_id)
        .await
        .unwrap()
        .map(Result::unwrap)
        .collect()
        .await;
    assert!(matches!(replayed.last(), Some(LogEntry::Finished)));
    let patches = replayed.iter().filter_map(|entry| match entry {
        LogEntry::JsonPatch(patch) => Some(patch),
        _ => None,
    });
    let entries = fold_conversation_patches(patches);
    let shown = entries.last().expect("the conversation shows the failure");
    assert!(matches!(
        shown.entry_type,
        NormalizedEntryType::ErrorMessage { .. }
    ));
    assert_eq!(shown.content, error.to_string());
}
