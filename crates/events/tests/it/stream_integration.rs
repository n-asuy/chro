//! The per-project and per-task streams: each opens with a snapshot read from
//! the database, then turns the changes writers publish after their writes
//! commit into patches.

use std::collections::HashSet;

use super::support::{
    added, apply, create_project, create_task, next_patch, replaced, setup, snapshot_document,
    Messages,
};
use db::{
    models::{AgentProfile, TaskDraft, TaskRecord, TaskRun, TaskSession},
    types::{RunPhase, RunStatus},
    DBService,
};
use events::{EventService, RunTransition};
use json_patch::PatchOperation;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// The capacity of each event topic: a subscriber further behind has lagged.
const TOPIC_CAPACITY: usize = 1024;

/// Insert a task draft using raw SQL (the model has no insert).
async fn insert_draft(db: &DBService, draft: &TaskDraft) {
    sqlx::query(
        "INSERT INTO task_drafts (id, task_id, retry_task_run_id, draft_type, prompt, image_ids, queued, sending, version, variant, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(draft.id)
    .bind(draft.task_id)
    .bind(draft.retry_task_run_id)
    .bind(draft.draft_type)
    .bind(&draft.prompt)
    .bind(&draft.image_ids)
    .bind(draft.queued as i32)
    .bind(draft.sending as i32)
    .bind(draft.version)
    .bind(&draft.variant)
    .bind(draft.created_at)
    .bind(draft.updated_at)
    .execute(db.pool())
    .await
    .unwrap();
}

async fn insert_run(db: &DBService, task_id: Uuid) -> TaskRun {
    let run = TaskRun::new_local(task_id, Some("test run".to_string()));
    run.insert(db.pool()).await.unwrap();
    run
}

async fn insert_session(db: &DBService, task_id: Uuid, run_id: Uuid, prompt: &str) -> TaskSession {
    let agent_id = AgentProfile::ensure_default_desktop_profile(db.pool())
        .await
        .unwrap();
    let mut session = TaskSession::new(task_id, agent_id, Some(prompt.to_string()));
    session.task_run_id = Some(run_id);
    session.insert(db.pool()).await.unwrap();
    session
}

/// Moves a run between lifecycle phases as the runner does: the status write
/// commits, then the transition is published.
async fn transition_run(
    events: &EventService,
    db: &DBService,
    run_id: Uuid,
    from: RunPhase,
    to: RunPhase,
) {
    sqlx::query("UPDATE task_runs SET status = ?, updated_at = datetime('now') WHERE id = ?")
        .bind(to.status())
        .bind(run_id)
        .execute(db.pool())
        .await
        .unwrap();
    events
        .run_transitioned(run_id, RunTransition { from, to })
        .await;
}

/// The members of a snapshot sent as one `replace` of `path`.
async fn snapshot_members(stream: &mut Messages, path: &str) -> Map<String, Value> {
    let operations = next_patch(stream).await;
    let (snapshot, members) = replaced(&operations);
    assert_eq!(snapshot, path);
    members.as_object().unwrap().clone()
}

// --- Snapshots ---------------------------------------------------------------

#[tokio::test]
async fn stream_tasks_returns_initial_snapshot() {
    let (events, db, _dir) = setup().await;
    let project = create_project(&db, "test-project").await;
    let task1 = create_task(&db, project.id, "Task 1").await;
    let task2 = create_task(&db, project.id, "Task 2").await;

    let mut stream = events.stream_tasks_raw(project.id).await.unwrap();
    let tasks = snapshot_members(&mut stream, "/tasks").await;
    assert_eq!(tasks.len(), 2);
    assert!(tasks.contains_key(&task1.id.to_string()));
    assert!(tasks.contains_key(&task2.id.to_string()));
}

#[tokio::test]
async fn stream_tasks_filters_by_project() {
    let (events, db, _dir) = setup().await;
    let project_a = create_project(&db, "project-a").await;
    let project_b = create_project(&db, "project-b").await;
    let task_a = create_task(&db, project_a.id, "Task A").await;
    create_task(&db, project_b.id, "Task B").await;

    let mut stream = events.stream_tasks_raw(project_a.id).await.unwrap();
    let tasks = snapshot_members(&mut stream, "/tasks").await;
    assert_eq!(tasks.len(), 1);
    assert!(tasks.contains_key(&task_a.id.to_string()));
}

#[tokio::test]
async fn stream_tasks_empty_project_returns_empty_snapshot() {
    let (events, db, _dir) = setup().await;
    let project = create_project(&db, "empty-project").await;

    let mut stream = events.stream_tasks_raw(project.id).await.unwrap();
    assert!(snapshot_members(&mut stream, "/tasks").await.is_empty());
}

#[tokio::test]
async fn stream_task_runs_returns_initial_snapshot() {
    let (events, db, _dir) = setup().await;
    let project = create_project(&db, "runs-project").await;
    let task = create_task(&db, project.id, "Task with Runs").await;
    let run = insert_run(&db, task.id).await;

    let mut stream = events.stream_task_runs_raw(task.id, None).await.unwrap();
    let runs = snapshot_members(&mut stream, "/task_runs").await;
    assert_eq!(runs.len(), 1);
    assert_eq!(
        runs[&run.id.to_string()]["project_id"],
        project.id.to_string()
    );
}

#[tokio::test]
async fn stream_task_runs_filters_by_task() {
    let (events, db, _dir) = setup().await;
    let project = create_project(&db, "multi-task-project").await;
    let task_a = create_task(&db, project.id, "Task A").await;
    let task_b = create_task(&db, project.id, "Task B").await;
    let run_a = insert_run(&db, task_a.id).await;
    insert_run(&db, task_b.id).await;

    let mut stream = events.stream_task_runs_raw(task_a.id, None).await.unwrap();
    let runs = snapshot_members(&mut stream, "/task_runs").await;
    assert_eq!(runs.len(), 1);
    assert!(runs.contains_key(&run_a.id.to_string()));
}

#[tokio::test]
async fn stream_task_sessions_returns_initial_snapshot() {
    let (events, db, _dir) = setup().await;
    let project = create_project(&db, "sessions-project").await;
    let task = create_task(&db, project.id, "Task with Sessions").await;
    let run = insert_run(&db, task.id).await;
    let session = insert_session(&db, task.id, run.id, "Follow up").await;

    let mut stream = events
        .stream_task_sessions_raw(task.id, None)
        .await
        .unwrap();
    let sessions = snapshot_members(&mut stream, "/task_sessions").await;
    assert_eq!(sessions.len(), 1);
    assert!(sessions.contains_key(&session.id.to_string()));
}

#[tokio::test]
async fn stream_task_sessions_filters_by_task() {
    let (events, db, _dir) = setup().await;
    let project = create_project(&db, "multi-session-project").await;
    let task_a = create_task(&db, project.id, "Task A").await;
    let task_b = create_task(&db, project.id, "Task B").await;
    let run_a = insert_run(&db, task_a.id).await;
    let run_b = insert_run(&db, task_b.id).await;
    let session_a = insert_session(&db, task_a.id, run_a.id, "Prompt A").await;
    insert_session(&db, task_b.id, run_b.id, "Prompt B").await;

    let mut stream = events
        .stream_task_sessions_raw(task_a.id, None)
        .await
        .unwrap();
    let sessions = snapshot_members(&mut stream, "/task_sessions").await;
    assert_eq!(sessions.len(), 1);
    assert!(sessions.contains_key(&session_a.id.to_string()));
}

#[tokio::test]
async fn stream_task_drafts_returns_initial_snapshot() {
    let (events, db, _dir) = setup().await;
    let project = create_project(&db, "drafts-project").await;
    let task = create_task(&db, project.id, "Task with Drafts").await;
    let draft = TaskDraft::new_initial(task.id, Some("Draft content".to_string()));
    insert_draft(&db, &draft).await;

    let mut stream = events.stream_task_drafts_raw(project.id).await.unwrap();
    let drafts = snapshot_members(&mut stream, "/task_drafts").await;
    assert_eq!(drafts.len(), 1);
    assert_eq!(
        drafts[&draft.id.to_string()]["project_id"],
        project.id.to_string()
    );
}

#[tokio::test]
async fn stream_task_drafts_filters_by_project() {
    let (events, db, _dir) = setup().await;
    let project_a = create_project(&db, "drafts-project-a").await;
    let project_b = create_project(&db, "drafts-project-b").await;
    let task_a = create_task(&db, project_a.id, "Task A").await;
    let task_b = create_task(&db, project_b.id, "Task B").await;
    let draft_a = TaskDraft::new_initial(task_a.id, Some("Draft A".to_string()));
    insert_draft(&db, &draft_a).await;
    insert_draft(
        &db,
        &TaskDraft::new_initial(task_b.id, Some("Draft B".to_string())),
    )
    .await;

    let mut stream = events.stream_task_drafts_raw(project_a.id).await.unwrap();
    let drafts = snapshot_members(&mut stream, "/task_drafts").await;
    assert_eq!(drafts.len(), 1);
    assert!(drafts.contains_key(&draft_a.id.to_string()));
}

#[tokio::test]
async fn a_windowed_run_stream_opens_with_the_newest_runs_and_their_sessions() {
    let (events, db, _dir) = setup().await;
    let project = create_project(&db, "window-project").await;
    let task = create_task(&db, project.id, "Long session").await;
    let mut runs = Vec::new();
    for minute in 0..5u32 {
        let mut run = TaskRun::new_local(task.id, None);
        run.status = RunStatus::Completed;
        run.created_at = format!("2026-12-01T10:{minute:02}:00Z").parse().unwrap();
        run.insert(db.pool()).await.unwrap();
        insert_session(&db, task.id, run.id, &format!("prompt {minute}")).await;
        runs.push(run);
    }

    let mut stream = events.stream_task_runs_raw(task.id, Some(2)).await.unwrap();
    let document = snapshot_document(&mut stream, json!({ "task_runs": {} })).await;
    let held = document["task_runs"].as_object().unwrap();
    assert_eq!(held.len(), 2);
    assert!(held.contains_key(&runs[4].id.to_string()));
    assert!(held.contains_key(&runs[3].id.to_string()));
    assert_eq!(document["run_window"], json!({ "has_older": true }));

    let mut sessions = events
        .stream_task_sessions_raw(task.id, Some(2))
        .await
        .unwrap();
    let document = snapshot_document(&mut sessions, json!({ "task_sessions": {} })).await;
    let mut prompts = document["task_sessions"]
        .as_object()
        .unwrap()
        .values()
        .map(|session| session["prompt"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    prompts.sort();
    assert_eq!(prompts, ["prompt 3", "prompt 4"]);

    let mut whole = events.stream_task_runs_raw(task.id, Some(5)).await.unwrap();
    let document = snapshot_document(&mut whole, json!({ "task_runs": {} })).await;
    assert_eq!(document["task_runs"].as_object().unwrap().len(), 5);
    assert_eq!(document["run_window"], json!({ "has_older": false }));
}

// --- Live tasks --------------------------------------------------------------

#[tokio::test]
async fn stream_tasks_receives_a_created_task_as_an_add() {
    let (events, db, _dir) = setup().await;
    let project = create_project(&db, "live-insert-project").await;
    let mut stream = events.stream_tasks_raw(project.id).await.unwrap();
    snapshot_members(&mut stream, "/tasks").await;

    let task = create_task(&db, project.id, "Live Task").await;
    events.task_created(task.id).await;

    let operations = next_patch(&mut stream).await;
    let (path, value) = added(&operations);
    assert_eq!(path, format!("/tasks/{}", task.id));
    assert_eq!(value["title"], "Live Task");
}

#[tokio::test]
async fn stream_tasks_receives_a_changed_task_as_a_replace() {
    let (events, db, _dir) = setup().await;
    let project = create_project(&db, "live-update-project").await;
    let task = create_task(&db, project.id, "Task to Update").await;
    let mut stream = events.stream_tasks_raw(project.id).await.unwrap();
    snapshot_members(&mut stream, "/tasks").await;

    TaskRecord::update_title(db.pool(), task.id, "Updated Title".to_string(), None)
        .await
        .unwrap();
    events.task_changed(task.id).await;

    let operations = next_patch(&mut stream).await;
    let (path, value) = replaced(&operations);
    assert_eq!(path, format!("/tasks/{}", task.id));
    assert_eq!(value["title"], "Updated Title");
}

#[tokio::test]
async fn stream_tasks_receives_a_removed_task_as_a_remove() {
    let (events, db, _dir) = setup().await;
    let project = create_project(&db, "remove-test-project").await;
    let task = create_task(&db, project.id, "Task to Remove").await;
    let mut stream = events.stream_tasks_raw(project.id).await.unwrap();
    snapshot_members(&mut stream, "/tasks").await;

    TaskRecord::delete(db.pool(), task.id).await.unwrap();
    events.task_removed(task.id, project.id);

    let operations = next_patch(&mut stream).await;
    let path = format!("/tasks/{}", task.id);
    assert!(
        matches!(operations.as_slice(), [PatchOperation::Remove(remove)] if remove.path == path),
        "{operations:?}"
    );
}

/// Another project's changes never reach the stream. The task topic is
/// ordered, so this project's change, published after them, is the next
/// message only if they were dropped.
#[tokio::test]
async fn stream_tasks_ignores_other_projects_changes() {
    let (events, db, _dir) = setup().await;
    let project_a = create_project(&db, "filter-project-a").await;
    let project_b = create_project(&db, "filter-project-b").await;
    let mut stream = events.stream_tasks_raw(project_a.id).await.unwrap();
    snapshot_members(&mut stream, "/tasks").await;

    let task_b = create_task(&db, project_b.id, "Task B").await;
    events.task_created(task_b.id).await;
    events.task_changed(task_b.id).await;
    TaskRecord::delete(db.pool(), task_b.id).await.unwrap();
    events.task_removed(task_b.id, project_b.id);
    let task_a = create_task(&db, project_a.id, "Task A").await;
    events.task_created(task_a.id).await;

    let operations = next_patch(&mut stream).await;
    assert_eq!(added(&operations).0, format!("/tasks/{}", task_a.id));
}

#[tokio::test]
async fn multiple_streams_receive_same_updates() {
    let (events, db, _dir) = setup().await;
    let project = create_project(&db, "multi-stream-project").await;
    let task = create_task(&db, project.id, "Shared Task").await;
    let mut first = events.stream_tasks_raw(project.id).await.unwrap();
    let mut second = events.stream_tasks_raw(project.id).await.unwrap();
    for stream in [&mut first, &mut second] {
        assert!(snapshot_members(stream, "/tasks")
            .await
            .contains_key(&task.id.to_string()));
    }

    TaskRecord::update_title(db.pool(), task.id, "Renamed".to_string(), None)
        .await
        .unwrap();
    events.task_changed(task.id).await;

    for stream in [&mut first, &mut second] {
        let operations = next_patch(stream).await;
        let (path, value) = replaced(&operations);
        assert_eq!(path, format!("/tasks/{}", task.id));
        assert_eq!(value["title"], "Renamed");
    }
}

/// Writers publish concurrently (several `chro task create` at once); every
/// insert reaches the open stream as its own add.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stream_tasks_receives_concurrent_inserts() {
    let (events, db, _dir) = setup().await;
    let project = create_project(&db, "concurrent-insert-project").await;
    let mut stream = events.stream_tasks_raw(project.id).await.unwrap();
    snapshot_members(&mut stream, "/tasks").await;

    let tasks = ["Hi", "Hi2", "Hi3"].map(|title| TaskRecord::new(project.id, title, None));
    let expected: HashSet<String> = tasks
        .iter()
        .map(|task| format!("/tasks/{}", task.id))
        .collect();
    let writers = tasks
        .into_iter()
        .map(|task| {
            let (events, pool) = (events.clone(), db.pool().clone());
            tokio::spawn(async move {
                task.insert(&pool).await.unwrap();
                events.task_created(task.id).await;
            })
        })
        .collect::<Vec<_>>();
    for writer in writers {
        writer.await.unwrap();
    }

    let mut received = HashSet::new();
    for _ in 0..expected.len() {
        let operations = next_patch(&mut stream).await;
        received.insert(added(&operations).0.to_string());
    }
    assert_eq!(received, expected);
}

/// A subscriber that falls more than a topic's capacity behind has lost
/// events it cannot name. The stream resends its snapshot, which holds what
/// the lost events said, and the document converges on the database.
#[tokio::test]
async fn stream_tasks_resyncs_with_full_snapshot_after_topic_lag() {
    let (events, db, _dir) = setup().await;
    let project = create_project(&db, "lag-project").await;
    let elsewhere = create_project(&db, "lag-elsewhere").await;
    let before = create_task(&db, project.id, "Task before lag").await;
    let mut stream = events.stream_tasks_raw(project.id).await.unwrap();
    let mut document = json!({});
    apply(&mut document, next_patch(&mut stream).await);

    // Published while the subscriber is not polling, then pushed out of the
    // topic by more events than it holds. The rename is the last event.
    let during = create_task(&db, project.id, "Task during lag").await;
    events.task_created(during.id).await;
    for _ in 0..2 * TOPIC_CAPACITY {
        events.task_removed(Uuid::new_v4(), elsewhere.id);
    }
    TaskRecord::update_title(db.pool(), before.id, "Renamed".to_string(), None)
        .await
        .unwrap();
    events.task_changed(before.id).await;

    let resync = next_patch(&mut stream).await;
    let (path, tasks) = replaced(&resync);
    assert_eq!(path, "/tasks", "the resync is the full snapshot");
    assert!(
        tasks.get(during.id.to_string()).is_some(),
        "the resync carries the task whose event was lost"
    );
    apply(&mut document, resync);

    // The events still retained follow; of them only the rename is this
    // project's.
    let operations = next_patch(&mut stream).await;
    assert_eq!(replaced(&operations).0, format!("/tasks/{}", before.id));
    apply(&mut document, operations);

    let mut fresh = events.stream_tasks_raw(project.id).await.unwrap();
    let current = snapshot_members(&mut fresh, "/tasks").await;
    assert_eq!(document["tasks"], Value::Object(current));
}

// --- Live runs ---------------------------------------------------------------

/// A run's transition is published once its write has committed, so the patch
/// carries the run as committed. The composer's Send/Stop button follows this
/// status, and a stale `running` would be the last word it gets.
#[tokio::test]
async fn a_run_transition_carries_the_committed_run() {
    let (events, db, _dir) = setup().await;
    let project = create_project(&db, "run-status-project").await;
    let task = create_task(&db, project.id, "Task with Run").await;
    let mut stream = events.stream_task_runs_raw(task.id, None).await.unwrap();
    snapshot_members(&mut stream, "/task_runs").await;

    let run = insert_run(&db, task.id).await;
    events.run_created(run.id).await;
    let operations = next_patch(&mut stream).await;
    let (path, value) = added(&operations);
    assert_eq!(path, format!("/task_runs/{}", run.id));
    assert_eq!(value["status"], "pending");
    assert_eq!(value["project_id"], project.id.to_string());

    for (from, to, status) in [
        (RunPhase::Pending, RunPhase::Running, "running"),
        (RunPhase::Running, RunPhase::Completed, "completed"),
    ] {
        transition_run(&events, &db, run.id, from, to).await;
        let operations = next_patch(&mut stream).await;
        let (path, value) = replaced(&operations);
        assert_eq!(path, format!("/task_runs/{}", run.id));
        assert_eq!(value["status"], status);
    }
}

/// A run stream follows its own task's runs: another task's run moving
/// through its lifecycle never reaches it. The run topic is ordered, so this
/// task's change, published after the other transition, is the next message
/// only if the transition was dropped.
#[tokio::test]
async fn another_tasks_run_transition_does_not_reach_this_tasks_run_stream() {
    let (events, db, _dir) = setup().await;
    let project = create_project(&db, "two-tasks-project").await;
    let mine = create_task(&db, project.id, "Mine").await;
    let other = create_task(&db, project.id, "Other").await;
    let my_run = insert_run(&db, mine.id).await;
    let other_run = insert_run(&db, other.id).await;
    let mut stream = events.stream_task_runs_raw(mine.id, None).await.unwrap();
    snapshot_members(&mut stream, "/task_runs").await;
    let mut others = events.stream_task_runs_raw(other.id, None).await.unwrap();
    snapshot_members(&mut others, "/task_runs").await;

    transition_run(
        &events,
        &db,
        other_run.id,
        RunPhase::Pending,
        RunPhase::Running,
    )
    .await;
    sqlx::query("UPDATE task_runs SET branch_name = ? WHERE id = ?")
        .bind("feature")
        .bind(my_run.id)
        .execute(db.pool())
        .await
        .unwrap();
    events.run_changed(my_run.id).await;

    let operations = next_patch(&mut stream).await;
    let (path, value) = replaced(&operations);
    assert_eq!(path, format!("/task_runs/{}", my_run.id));
    assert_eq!(value["branch_name"], "feature");

    let operations = next_patch(&mut others).await;
    let (path, value) = replaced(&operations);
    assert_eq!(path, format!("/task_runs/{}", other_run.id));
    assert_eq!(value["status"], "running");
}

/// A deleted task takes its runs with it, so its run stream empties.
#[tokio::test]
async fn a_removed_task_empties_its_run_stream() {
    let (events, db, _dir) = setup().await;
    let project = create_project(&db, "runs-remove-project").await;
    let task = create_task(&db, project.id, "Task with Runs").await;
    let run = insert_run(&db, task.id).await;
    let mut stream = events.stream_task_runs_raw(task.id, None).await.unwrap();
    let mut document = snapshot_document(&mut stream, json!({})).await;
    assert!(document["task_runs"].get(run.id.to_string()).is_some());

    TaskRecord::delete(db.pool(), task.id).await.unwrap();
    events.task_removed(task.id, project.id);

    let operations = next_patch(&mut stream).await;
    let (path, runs) = replaced(&operations);
    assert_eq!(path, "/task_runs");
    assert_eq!(runs, &json!({}));
    apply(&mut document, operations);
    assert_eq!(document["task_runs"], json!({}));
}

// --- Live sessions and drafts ------------------------------------------------

#[tokio::test]
async fn stream_task_sessions_receives_a_created_and_a_changed_session() {
    let (events, db, _dir) = setup().await;
    let project = create_project(&db, "session-live-project").await;
    let task = create_task(&db, project.id, "Task with Session Updates").await;
    let run = insert_run(&db, task.id).await;
    let mut stream = events
        .stream_task_sessions_raw(task.id, None)
        .await
        .unwrap();
    snapshot_members(&mut stream, "/task_sessions").await;

    let session = insert_session(&db, task.id, run.id, "Live follow-up prompt").await;
    events.session_created(session.id).await;
    let operations = next_patch(&mut stream).await;
    let (path, value) = added(&operations);
    assert_eq!(path, format!("/task_sessions/{}", session.id));
    assert_eq!(value["prompt"], "Live follow-up prompt");

    TaskSession::set_summary_by_run_id(db.pool(), run.id, "Answered")
        .await
        .unwrap();
    events.session_changed(session.id).await;
    let operations = next_patch(&mut stream).await;
    let (path, value) = replaced(&operations);
    assert_eq!(path, format!("/task_sessions/{}", session.id));
    assert_eq!(value["summary"], "Answered");
}

/// A draft goes away with its task; the drafts stream answers the removal of
/// one of its project's tasks with its snapshot, which no longer holds it.
#[tokio::test]
async fn stream_task_drafts_resends_its_snapshot_when_a_task_is_removed() {
    let (events, db, _dir) = setup().await;
    let project = create_project(&db, "drafts-remove-project").await;
    let kept = create_task(&db, project.id, "Kept").await;
    let doomed = create_task(&db, project.id, "Doomed").await;
    let kept_draft = TaskDraft::new_initial(kept.id, Some("Kept draft".to_string()));
    insert_draft(&db, &kept_draft).await;
    insert_draft(
        &db,
        &TaskDraft::new_initial(doomed.id, Some("Doomed draft".to_string())),
    )
    .await;
    let mut stream = events.stream_task_drafts_raw(project.id).await.unwrap();
    assert_eq!(snapshot_members(&mut stream, "/task_drafts").await.len(), 2);

    TaskRecord::delete(db.pool(), doomed.id).await.unwrap();
    events.task_removed(doomed.id, project.id);

    let drafts = snapshot_members(&mut stream, "/task_drafts").await;
    assert_eq!(
        drafts.keys().cloned().collect::<Vec<_>>(),
        vec![kept_draft.id.to_string()]
    );
}
