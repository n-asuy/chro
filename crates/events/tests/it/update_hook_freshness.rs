//! The DB change hook must broadcast the *committed* row, never the row as it
//! looked before the write it is reporting.
//!
//! The hook fires from inside the writing statement and then reads the row back
//! on a different pool connection. Under WAL that reader sees the last committed
//! snapshot, so a read that wins the race against the writer's commit publishes
//! the pre-update value — and because no further change fires for that row, the
//! stale value is the last word every subscriber ever gets.

use super::support::{create_project, setup, setup_with_reader};
use db::{
    models::{TaskRecord, TaskRun},
    types::RunStatus,
    DBService,
};
use json_patch::{Patch, PatchOperation};
use log_types::LogEntry;
use std::collections::HashMap;
use uuid::Uuid;

/// Mirrors `mark_run_completion`: an autocommit UPDATE that moves a run to a
/// terminal status. This is the write whose broadcast the composer's Send/Stop
/// button depends on.
async fn complete_run(db: &DBService, run_id: Uuid) {
    sqlx::query(
        "UPDATE task_runs
         SET status = 'completed', exit_code = 0, completed_at = datetime('now'), updated_at = datetime('now')
         WHERE id = ?",
    )
    .bind(run_id)
    .execute(db.pool())
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn database_snapshots_and_live_changes_do_not_accumulate_in_global_history() {
    let (events, db, _temp) = setup().await;
    let project = create_project(&db, "history-free").await;
    let task = TaskRecord::new(project.id, "history-free", None);
    task.insert(db.pool()).await.unwrap();
    events.hydrate().await.unwrap();
    assert!(events.msg_store().history().is_empty());

    let mut receiver = events.msg_store().subscribe();
    let run = TaskRun::new_local(task.id, None);
    run.insert(db.pool()).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let entry = receiver.recv().await.unwrap();
            if run_statuses(entry).iter().any(|(id, _)| *id == run.id) {
                break;
            }
        }
    })
    .await
    .expect("the live run change is still delivered");
    assert!(events.msg_store().history().is_empty());
}

/// The dispatcher may read several committed changes as the same latest row.
/// A later task insert is a queue fence: its broadcast proves that the single
/// dispatcher has processed every earlier completion, without assuming a delay
/// between a database commit and its asynchronous broadcast.
async fn statuses_through_fence(
    receiver: &mut tokio::sync::broadcast::Receiver<LogEntry>,
    fence: Uuid,
) -> HashMap<Uuid, String> {
    let fence_path = format!("/tasks/{fence}");
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let mut last = HashMap::new();
        loop {
            let entry = receiver.recv().await.unwrap();
            let is_fence = matches!(&entry, LogEntry::JsonPatch(value) if
                value.as_array().unwrap().iter().any(|op|
                    op.get("path").and_then(|path| path.as_str()) == Some(fence_path.as_str())));
            last.extend(run_statuses(entry));
            if is_fence {
                return last;
            }
        }
    })
    .await
    .expect("the dispatcher must reach the completion fence")
}

/// One idle turn ends at a time. A quiet interval is not a delivery fence:
/// under host load the insert's `running` may be buffered while the completion
/// is still waiting for the dispatcher. Assert the last value only once the
/// dispatcher has processed a write committed after the completion.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_isolated_completion_is_broadcast_as_completed() {
    const TURNS: usize = 120;

    let (event_service, db, _temp_dir) = setup().await;
    let project = create_project(&db, "idle-completion").await;
    let task = TaskRecord::new(project.id, "idle completion", None);
    task.insert(db.pool()).await.unwrap();
    event_service.hydrate().await.unwrap();

    let mut receiver = event_service.msg_store().subscribe();

    for _ in 0..TURNS {
        let mut run = TaskRun::new_local(task.id, Some("turn".to_string()));
        run.status = RunStatus::Running;
        run.insert(db.pool()).await.unwrap();

        // Observe the insert rather than sleeping to guess when it drained.
        let inserted = TaskRecord::new(project.id, "insert fence", None);
        inserted.insert(db.pool()).await.unwrap();
        assert_eq!(
            statuses_through_fence(&mut receiver, inserted.id)
                .await
                .get(&run.id)
                .map(String::as_str),
            Some("running")
        );

        complete_run(&db, run.id).await;
        let completed = TaskRecord::new(project.id, "completion fence", None);
        completed.insert(db.pool()).await.unwrap();
        assert_eq!(
            statuses_through_fence(&mut receiver, completed.id)
                .await
                .get(&run.id)
                .map(String::as_str),
            Some("completed")
        );
    }
}

/// Force the false failure's interleaving without timing or scheduler luck:
/// the insert broadcast is buffered, the completion commits, and read-back is
/// blocked by leased pool connections. Database completion cannot imply that
/// the last broadcast already observed is the completion broadcast.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_committed_completion_can_still_be_waiting_for_broadcast() {
    let (events, db, reader, _temp) = setup_with_reader().await;
    let project = create_project(&db, "delayed-completion").await;
    let task = TaskRecord::new(project.id, "delayed completion", None);
    task.insert(db.pool()).await.unwrap();
    events.hydrate().await.unwrap();
    let mut observer = events.msg_store().subscribe();
    let mut insert_ack = events.msg_store().subscribe();

    let mut run = TaskRun::new_local(task.id, None);
    run.status = RunStatus::Running;
    run.insert(db.pool()).await.unwrap();
    let inserted = TaskRecord::new(project.id, "insert fence", None);
    inserted.insert(db.pool()).await.unwrap();
    assert_eq!(
        statuses_through_fence(&mut insert_ack, inserted.id)
            .await
            .get(&run.id)
            .map(String::as_str),
        Some("running")
    );

    // Only the dispatcher's unhooked pool is gated. The hooked writer can
    // commit freely, but no completion read-back can acquire a connection.
    let mut leased = Vec::new();
    for _ in 0..reader.pool().options().get_max_connections() {
        leased.push(reader.pool().acquire().await.unwrap());
    }
    complete_run(&db, run.id).await;
    let completed = TaskRecord::new(project.id, "completion fence", None);
    completed.insert(db.pool()).await.unwrap();
    assert_eq!(
        TaskRun::find_by_id(db.pool(), run.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        RunStatus::Completed
    );
    assert_eq!(
        statuses_through_fence(&mut observer, inserted.id)
            .await
            .get(&run.id)
            .map(String::as_str),
        Some("running")
    );
    assert!(matches!(
        observer.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));

    let delivered = statuses_through_fence(&mut observer, completed.id);
    tokio::pin!(delivered);
    assert!(futures::poll!(&mut delivered).is_pending());
    drop(leased);
    assert_eq!(
        delivered.await.get(&run.id).map(String::as_str),
        Some("completed")
    );
}

/// Every `/task_runs/<id>` status carried by one broadcast entry.
fn run_statuses(entry: LogEntry) -> Vec<(Uuid, String)> {
    let LogEntry::JsonPatch(value) = entry else {
        return Vec::new();
    };
    let patch: Patch = serde_json::from_value(value).unwrap();
    let mut out = Vec::new();
    for op in patch.0 {
        let (path, value) = match op {
            PatchOperation::Add(op) => (op.path, op.value),
            PatchOperation::Replace(op) => (op.path, op.value),
            _ => continue,
        };
        let Some(id) = path.strip_prefix("/task_runs/") else {
            continue;
        };
        let Ok(id) = Uuid::parse_str(id) else {
            continue;
        };
        out.push((
            id,
            value
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("<missing>")
                .to_string(),
        ));
    }
    out
}

/// Before the hooks deferred publishing to the commit hook this failed on every
/// run under WAL, with 3-7% of the 300 completions published as still `running`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn completion_hook_never_broadcasts_a_stale_running_status() {
    const RUNS: usize = 300;

    let (event_service, db, _temp_dir) = setup().await;
    let project = create_project(&db, "hook-freshness").await;
    let task = TaskRecord::new(project.id, "hook freshness", None);
    task.insert(db.pool()).await.unwrap();
    event_service.hydrate().await.unwrap();

    let mut receiver = event_service.msg_store().subscribe();

    let mut run_ids = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        let mut run = TaskRun::new_local(task.id, Some("stress".to_string()));
        run.status = RunStatus::Running;
        run.insert(db.pool()).await.unwrap();
        run_ids.push(run.id);
    }
    for run_id in &run_ids {
        complete_run(&db, *run_id).await;
    }

    // Drain until every run has been reported at least once, then a little
    // longer so a late-arriving patch can still overwrite an earlier one.
    let mut last_status: HashMap<Uuid, String> = HashMap::new();
    let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        let Ok(Ok(entry)) = tokio::time::timeout(
            remaining.min(tokio::time::Duration::from_millis(500)),
            receiver.recv(),
        )
        .await
        else {
            if last_status.len() == RUNS {
                break;
            }
            continue;
        };
        let LogEntry::JsonPatch(value) = entry else {
            continue;
        };
        let patch: Patch = serde_json::from_value(value).unwrap();
        for op in patch.0 {
            let (path, value) = match op {
                PatchOperation::Add(op) => (op.path, op.value),
                PatchOperation::Replace(op) => (op.path, op.value),
                _ => continue,
            };
            let Some(id) = path.strip_prefix("/task_runs/") else {
                continue;
            };
            let Ok(id) = Uuid::parse_str(id) else {
                continue;
            };
            let status = value
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("<missing>")
                .to_string();
            last_status.insert(id, status);
        }
    }

    let stale: Vec<_> = run_ids
        .iter()
        .filter(|id| last_status.get(id).map(String::as_str) != Some("completed"))
        .map(|id| (*id, last_status.get(id).cloned()))
        .collect();

    assert!(
        stale.is_empty(),
        "{}/{} completed runs were last broadcast with a stale status: {:?}",
        stale.len(),
        RUNS,
        &stale[..stale.len().min(5)]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn first_archive_after_hydration_publishes_the_committed_status() {
    use futures::StreamExt;
    let (events, db, _temp) = setup().await;
    // Existing records predate hook installation, as on application startup.
    let unhooked = DBService::new_with_path(_temp.path().join("test.db"))
        .await
        .unwrap();
    let project = create_project(&unhooked, "archive").await;
    let tasks = (0..120)
        .map(|_| TaskRecord::new(project.id, "archive me", None))
        .collect::<Vec<_>>();
    for task in &tasks {
        task.insert(unhooked.pool()).await.unwrap();
    }
    events.hydrate().await.unwrap();
    let mut stream = events.stream_tasks_raw(project.id).await.unwrap();
    stream.next().await.unwrap().unwrap();
    for task in tasks {
        TaskRecord::update_status(db.pool(), task.id, db::types::TaskStatus::Cancelled)
            .await
            .unwrap();
        // Verify persistence before examining the feed.
        assert_eq!(
            TaskRecord::get(db.pool(), task.id).await.unwrap().status,
            db::types::TaskStatus::Cancelled
        );
        let entry = tokio::time::timeout(std::time::Duration::from_secs(3), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let LogEntry::JsonPatch(value) = entry else {
            panic!("expected patch")
        };
        let patch: Patch = serde_json::from_value(value).unwrap();
        let statuses = patch
            .0
            .iter()
            .filter_map(|op| match op {
                PatchOperation::Add(op) => op.value.get("status").and_then(|s| s.as_str()),
                PatchOperation::Replace(op) => op.value.get("status").and_then(|s| s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(statuses, ["cancelled"]);
    }
}
