//! What this computer does with a cloud turn's result when the session's
//! files changed while the turn ran: the result waits, nothing new starts
//! meanwhile, and each choice leaves both sides recoverable.

use std::path::{Path, PathBuf};

use db::models::{CloudTurn, CloudTurnOutcome, ProjectRecord, TaskRecord, TaskRun};
use executors::{executors::BaseCodingAgent, profile::ExecutorProfileId};
use local_runtime::{
    cloud::{checkout, git, transport::refs, workstate},
    CloudResultChoice, LocalRuntime,
};
use runtime::{
    Runtime, RuntimeError, SendTaskMessageParams, StartExecutionSessionParams, TaskService,
};
use server_contract::{ExecutionLocation, RemoteHostId};
use uuid::Uuid;

async fn runtime(temp: &tempfile::TempDir) -> (super::support::Environment, LocalRuntime) {
    let environment = super::support::environment().await;
    super::support::configure(temp);
    (environment, super::support::bootstrap_runtime(temp).await)
}

async fn repo(dir: &Path) -> PathBuf {
    tokio::fs::create_dir_all(dir).await.unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.name", "Test"],
        &["config", "user.email", "test@example.test"],
    ] {
        git(dir, args).await.unwrap();
    }
    tokio::fs::write(dir.join("shared.txt"), "base\n")
        .await
        .unwrap();
    tokio::fs::write(dir.join("other.txt"), "base\n")
        .await
        .unwrap();
    git(dir, &["add", "-A"]).await.unwrap();
    git(dir, &["commit", "-q", "-m", "base"]).await.unwrap();
    dir.to_path_buf()
}

async fn read(path: PathBuf) -> String {
    tokio::fs::read_to_string(path).await.unwrap()
}

/// A finished cloud turn in `checkout` whose result came back after the
/// checkout changed: the cloud committed an edit to shared.txt, and here
/// `local_edit` went into other.txt or shared.txt meanwhile.
async fn diverged_turn(
    runtime: &LocalRuntime,
    checkout: &Path,
    local_file: &str,
) -> (TaskRecord, TaskRun) {
    let pool = runtime.db().pool();
    let project = ProjectRecord::ensure_with_name_hint(pool, &checkout.to_string_lossy(), None)
        .await
        .unwrap();
    let session = TaskRecord::new(project.id, "cloud", None);
    session.insert(pool).await.unwrap();
    let mut turn = TaskRun::new_local(session.id, None);
    turn.workspace_path = Some(checkout.to_string_lossy().into_owned());
    turn.container_ref = turn.workspace_path.clone();
    turn.insert(pool).await.unwrap();
    sqlx::query("UPDATE task_runs SET status = 'completed' WHERE id = ?")
        .bind(turn.id)
        .execute(pool)
        .await
        .unwrap();

    let start = checkout::capture(checkout).await.unwrap();
    tokio::fs::write(checkout.join("shared.txt"), "cloud\n")
        .await
        .unwrap();
    git(checkout, &["commit", "-q", "-am", "cloud work"])
        .await
        .unwrap();
    let result = checkout::capture(checkout).await.unwrap();
    git(
        checkout,
        &[
            "update-ref",
            &refs::result(session.id, turn.id),
            &result[0].commit,
        ],
    )
    .await
    .unwrap();
    checkout::gather(checkout, &result, &refs::result_nested(session.id, turn.id))
        .await
        .unwrap();
    checkout::restore(
        checkout,
        &start,
        &refs::snapshot_nested(session.id, turn.id),
    )
    .await
    .unwrap();
    tokio::fs::write(checkout.join(local_file), "local\n")
        .await
        .unwrap();

    let json = |states| serde_json::to_string(states).unwrap();
    CloudTurn::start(pool, turn.id, session.id, &json(&start))
        .await
        .unwrap();
    CloudTurn::finish(
        pool,
        turn.id,
        Some(&json(&result)),
        CloudTurnOutcome::Diverged,
    )
    .await
    .unwrap();
    (session, turn)
}

#[tokio::test]
async fn a_waiting_result_blocks_new_turns_until_a_choice_is_made() {
    let temp = tempfile::tempdir().unwrap();
    let (_environment, runtime) = runtime(&temp).await;
    let checkout = repo(&temp.path().join("checkout")).await;
    let (session, turn) = diverged_turn(&runtime, &checkout, "other.txt").await;

    let waiting = CloudTurn::waiting(runtime.db().pool(), session.id)
        .await
        .unwrap();
    assert_eq!(waiting.map(|t| t.task_run_id), Some(turn.id));
    let refused = TaskService::new(&runtime)
        .send_task_message(SendTaskMessageParams::text(session.id, "next".into()))
        .await
        .unwrap_err();
    assert!(
        matches!(refused, RuntimeError::BadRequest(m) if m.contains("cloud result")),
        "{refused}"
    );

    let kept = runtime
        .resolve_cloud_result(turn.id, CloudResultChoice::Keep)
        .await
        .unwrap();
    assert_eq!(kept.outcome, CloudTurnOutcome::Kept);
    assert_eq!(read(checkout.join("other.txt")).await, "local\n");
    assert_eq!(read(checkout.join("shared.txt")).await, "base\n");
    assert!(CloudTurn::waiting(runtime.db().pool(), session.id)
        .await
        .unwrap()
        .is_none());
    assert!(
        runtime
            .resolve_cloud_result(turn.id, CloudResultChoice::Merge)
            .await
            .is_err(),
        "a result is dealt with once"
    );
}

#[tokio::test]
async fn merging_keeps_both_sides_and_sets_this_side_aside() {
    let temp = tempfile::tempdir().unwrap();
    let (_environment, runtime) = runtime(&temp).await;
    let checkout = repo(&temp.path().join("checkout")).await;
    let (session, turn) = diverged_turn(&runtime, &checkout, "other.txt").await;
    let resolution = runtime
        .resolve_cloud_result(turn.id, CloudResultChoice::Merge)
        .await
        .unwrap();
    assert_eq!(resolution.outcome, CloudTurnOutcome::Merged);
    assert!(resolution.conflicts.is_empty());
    assert_eq!(read(checkout.join("shared.txt")).await, "cloud\n");
    assert_eq!(read(checkout.join("other.txt")).await, "local\n");
    assert_eq!(
        git(&checkout, &["log", "-1", "--format=%s"]).await.unwrap(),
        "cloud work"
    );
    let aside = git(
        &checkout,
        &["rev-parse", "--verify", &refs::local(session.id, turn.id)],
    )
    .await;
    assert!(aside.is_ok(), "this computer's changes stay recoverable");
}

#[tokio::test]
async fn a_merge_that_overlaps_reports_its_conflicts() {
    let temp = tempfile::tempdir().unwrap();
    let (_environment, runtime) = runtime(&temp).await;
    let checkout = repo(&temp.path().join("checkout")).await;
    let (_, turn) = diverged_turn(&runtime, &checkout, "shared.txt").await;
    let resolution = runtime
        .resolve_cloud_result(turn.id, CloudResultChoice::Merge)
        .await
        .unwrap();
    assert_eq!(resolution.conflicts, vec!["shared.txt".to_string()]);
    let stored = CloudTurn::find(runtime.db().pool(), turn.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.conflicts.as_deref(), Some("[\"shared.txt\"]"));
    assert!(read(checkout.join("shared.txt")).await.contains("<<<<<<<"));
}

#[tokio::test]
async fn replacing_takes_the_result_and_sets_this_side_aside() {
    let temp = tempfile::tempdir().unwrap();
    let (_environment, runtime) = runtime(&temp).await;
    let checkout = repo(&temp.path().join("checkout")).await;
    let (session, turn) = diverged_turn(&runtime, &checkout, "other.txt").await;
    let local = workstate::capture(&checkout).await.unwrap();
    runtime
        .resolve_cloud_result(turn.id, CloudResultChoice::Replace)
        .await
        .unwrap();
    assert_eq!(read(checkout.join("shared.txt")).await, "cloud\n");
    assert_eq!(read(checkout.join("other.txt")).await, "base\n");
    assert_eq!(
        git(&checkout, &["rev-parse", &refs::local(session.id, turn.id)])
            .await
            .unwrap(),
        local
    );
}

#[tokio::test]
async fn agents_the_cloud_image_lacks_cannot_start_in_cloud() {
    let temp = tempfile::tempdir().unwrap();
    let (_environment, runtime) = runtime(&temp).await;
    let checkout = repo(&temp.path().join("checkout")).await;
    for agent in [BaseCodingAgent::Hermes, BaseCodingAgent::Antigravity] {
        let refused = TaskService::new(&runtime)
            .start_execution_session(StartExecutionSessionParams {
                execution_location: Some(ExecutionLocation::Cloud),
                prompt: Some("hello".into()),
                workspace_path: checkout.clone(),
                resume_session_id: None,
                force_new_attempt: None,
                task_id: None,
                executor_profile_id: Some(ExecutorProfileId::new(agent)),
                image_ids: None,
                use_worktree: None,
                target_branch: None,
                selected_skill_ids: Vec::new(),
                context_refs: Vec::new(),
            })
            .await
            .unwrap_err();
        assert!(
            matches!(&refused, RuntimeError::BadRequest(m) if m.contains("not in Cloud")),
            "{agent}: {refused}"
        );
    }
    let runs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM task_runs")
        .fetch_one(runtime.db().pool())
        .await
        .unwrap();
    assert_eq!(runs, 0, "nothing was created for a refused start");
}

async fn location(runtime: &LocalRuntime, session: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT location FROM session_execution_locations WHERE task_id = ?")
        .bind(session)
        .fetch_optional(runtime.db().pool())
        .await
        .unwrap()
}

/// A session moves between turns only: not while a turn runs, not while a
/// cloud result waits, and to Cloud only with an agent the cloud image has.
#[tokio::test]
async fn a_session_moves_between_turns_when_nothing_holds_it() {
    let temp = tempfile::tempdir().unwrap();
    let (_environment, runtime) = runtime(&temp).await;
    let checkout = repo(&temp.path().join("checkout")).await;
    let pool = runtime.db().pool();
    let project = ProjectRecord::ensure_with_name_hint(pool, &checkout.to_string_lossy(), None)
        .await
        .unwrap();
    let session = TaskRecord::new(project.id, "move", None);
    session.insert(pool).await.unwrap();
    let mut turn = TaskRun::new_local(session.id, None);
    turn.workspace_path = Some(checkout.to_string_lossy().into_owned());
    turn.container_ref = turn.workspace_path.clone();
    turn.executor_label =
        Some(serde_json::to_string(&ExecutorProfileId::new(BaseCodingAgent::Hermes)).unwrap());
    turn.insert(pool).await.unwrap();
    let tasks = TaskService::new(&runtime);

    sqlx::query("UPDATE task_runs SET status = 'running' WHERE id = ?")
        .bind(turn.id)
        .execute(pool)
        .await
        .unwrap();
    assert!(matches!(
        tasks
            .move_session(session.id, ExecutionLocation::Cloud)
            .await,
        Err(RuntimeError::SessionBusy)
    ));

    sqlx::query("UPDATE task_runs SET status = 'completed' WHERE id = ?")
        .bind(turn.id)
        .execute(pool)
        .await
        .unwrap();
    let refused = tasks
        .move_session(session.id, ExecutionLocation::Cloud)
        .await
        .unwrap_err();
    assert!(
        matches!(&refused, RuntimeError::BadRequest(m) if m.contains("not in Cloud")),
        "{refused}"
    );

    sqlx::query("UPDATE task_runs SET executor_label = ? WHERE id = ?")
        .bind(serde_json::to_string(&ExecutorProfileId::new(BaseCodingAgent::Codex)).unwrap())
        .bind(turn.id)
        .execute(pool)
        .await
        .unwrap();
    tasks
        .move_session(session.id, ExecutionLocation::Cloud)
        .await
        .unwrap();
    assert_eq!(
        location(&runtime, session.id).await.as_deref(),
        Some("cloud")
    );
    tasks
        .move_session(session.id, ExecutionLocation::Computer)
        .await
        .unwrap();
    assert_eq!(
        location(&runtime, session.id).await.as_deref(),
        Some("computer")
    );

    CloudTurn::start(pool, turn.id, session.id, "start")
        .await
        .unwrap();
    CloudTurn::finish(pool, turn.id, Some("result"), CloudTurnOutcome::Diverged)
        .await
        .unwrap();
    assert!(tasks
        .move_session(session.id, ExecutionLocation::Cloud)
        .await
        .is_err());
    let host = ExecutionLocation::RemoteHost(RemoteHostId::from_uuid(Uuid::new_v4()));
    assert!(tasks.move_session(session.id, host).await.is_err());
}
