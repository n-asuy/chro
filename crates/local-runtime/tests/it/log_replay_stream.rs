use db::models::{ProjectRecord, TaskRecord, TaskRun};
use futures::StreamExt;
use local_runtime::LocalRuntime;
use local_runtime::TaskService;
use log_types::LogEntry;
use uuid::Uuid;

async fn insert_run(runtime: &LocalRuntime) -> Uuid {
    let project = ProjectRecord::ensure_with_name_hint(runtime.db().pool(), "/tmp/repo", None)
        .await
        .unwrap()
        .project;
    let task = TaskRecord::new(project.id, "test task", None);
    task.insert(runtime.db().pool()).await.unwrap();
    let run = TaskRun::new_local(task.id, None);
    run.insert(runtime.db().pool()).await.unwrap();
    run.id
}

async fn collect_replay(runtime: &LocalRuntime, run_id: Uuid) -> Vec<LogEntry> {
    runtime
        .stream_logs(run_id)
        .await
        .unwrap()
        .map(Result::unwrap)
        .collect()
        .await
}

#[tokio::test]
async fn replay_finishes_for_empty_and_persisted_runs() {
    let _env = super::support::environment().await;
    let temp = tempfile::tempdir().unwrap();
    super::support::configure(&temp);
    let runtime = super::support::bootstrap_runtime(&temp).await;
    for (case, persisted) in [("empty run", false), ("persisted assistant reply", true)] {
        let run_id = insert_run(&runtime).await;
        if persisted {
            runtime.append_stdout(run_id, r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"hello"}]}}"#).await.unwrap();
        }
        let entries = collect_replay(&runtime, run_id).await;
        if persisted {
            assert!(
                entries
                    .iter()
                    .any(|entry| matches!(entry, LogEntry::JsonPatch(_))),
                "{case}: persisted content must replay"
            );
            assert!(
                matches!(entries.last(), Some(LogEntry::Finished)),
                "{case}: replay must finish"
            );
        } else {
            assert!(
                matches!(entries.as_slice(), [LogEntry::Finished]),
                "{case}: empty replay has only its terminal marker"
            );
        }
    }
}

/// Clients follow a run's log as soon as its row appears in the change feed,
/// which happens before the executor starts. That stream must stay attached
/// for the live log: ending it as an empty replay made clients record the run
/// as having no reply.
#[tokio::test]
async fn a_live_run_streams_from_the_moment_its_row_exists() {
    let _env = super::support::environment().await;
    let temp = tempfile::tempdir().unwrap();
    super::support::configure(&temp);
    let runtime = super::support::bootstrap_runtime(&temp).await;
    let project = ProjectRecord::ensure_with_name_hint(runtime.db().pool(), "/tmp/repo", None)
        .await
        .unwrap()
        .project;
    let task = TaskRecord::new(project.id, "test task", None);
    task.insert(runtime.db().pool()).await.unwrap();
    let run = TaskRun::new_local(task.id, Some("follow-up".into()));

    TaskService::new(&runtime)
        .insert_live_run(&run)
        .await
        .unwrap();
    let mut followed = runtime.stream_logs(run.id).await.unwrap();

    let early = tokio::time::timeout(std::time::Duration::from_millis(200), followed.next()).await;
    assert!(
        early.is_err(),
        "a run that has not started yet must not end its log stream: {early:?}"
    );

    // A run that ends without ever launching still ends its followers.
    runtime.stop_run(run.id).await.unwrap().await;
    let rest: Vec<LogEntry> = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        followed.map(Result::unwrap).collect(),
    )
    .await
    .expect("the stream ends once the run is cancelled");
    assert!(matches!(rest.last(), Some(LogEntry::Finished)));
}
