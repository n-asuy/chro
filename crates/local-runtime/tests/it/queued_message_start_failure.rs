use db::models::{ProjectRecord, SessionQueueItem, TaskRecord};
use local_runtime::{SendTaskMessageParams, TaskService, WhenBusy};

#[tokio::test]
async fn adding_to_an_idle_backlog_acknowledges_the_item_when_the_head_cannot_start() {
    let _env = super::support::environment().await;
    let temp = tempfile::tempdir().unwrap();
    super::support::configure(&temp);
    let runtime = super::support::bootstrap_runtime(&temp).await;
    let pool = runtime.db().pool();
    let project = ProjectRecord::ensure_with_name_hint(
        pool,
        temp.path().join("missing").to_str().unwrap(),
        None,
    )
    .await
    .unwrap()
    .project;
    let task = TaskRecord::new(project.id, "idle backlog", None);
    task.insert(pool).await.unwrap();
    SessionQueueItem::enqueue(pool, task.id, "earlier", None)
        .await
        .unwrap();
    let outcome = TaskService::new(&runtime)
        .deliver(
            SendTaskMessageParams::text(task.id, "next".into()),
            WhenBusy::Queue,
        )
        .await;
    assert!(
        matches!(
            outcome,
            Ok(local_runtime::SendOutcome::Queued { position: 2 })
        ),
        "{outcome:?}"
    );
    let waiting = SessionQueueItem::list_by_task(pool, task.id).await.unwrap();
    assert_eq!(
        waiting
            .iter()
            .map(|item| item.prompt.as_str())
            .collect::<Vec<_>>(),
        ["earlier", "next"]
    );
}
