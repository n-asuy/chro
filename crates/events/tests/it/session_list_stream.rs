//! The phone's session list stream against a real database: the snapshot
//! holds the window and the counts, and every published change arrives as one
//! message that also rewrites the counts it changed.

use super::support::{apply, create_project, next_patch, setup};

use db::{
    models::{ProjectRecord, SessionSort, SessionWindow, TaskRecord},
    types::TaskStatus,
    DBService,
};
use json_patch::PatchOperation;
use serde_json::json;

async fn task(db: &DBService, project: &ProjectRecord, title: &str) -> TaskRecord {
    let task = TaskRecord::new(project.id, title, Some("description ".repeat(500)));
    task.insert(db.pool()).await.unwrap();
    task
}

fn window(per_project: usize) -> SessionWindow {
    SessionWindow {
        per_project,
        recent: 0,
        ..SessionWindow::new(SessionSort::Recent)
    }
}

#[tokio::test]
async fn the_snapshot_holds_the_window_and_every_projects_counts() {
    let (events, db, _dir) = setup().await;
    let repo = create_project(&db, "repo").await;
    let older = task(&db, &repo, "older").await;
    sqlx::query("UPDATE task_records SET updated_at = '2000-01-01 00:00:00' WHERE id = ?")
        .bind(older.id)
        .execute(db.pool())
        .await
        .unwrap();
    let newer = task(&db, &repo, "newer").await;
    let archived = task(&db, &repo, "archived").await;
    TaskRecord::update_status(db.pool(), archived.id, TaskStatus::Cancelled)
        .await
        .unwrap();

    let mut stream = events.stream_session_list_raw(window(1)).await.unwrap();
    let snapshot = next_patch(&mut stream).await;

    let [PatchOperation::Add(tasks), PatchOperation::Add(counts)] = snapshot.as_slice() else {
        panic!("expected the tasks and the counts, got {snapshot:?}");
    };
    assert_eq!(tasks.path, "/tasks");
    let tasks = tasks.value.as_object().unwrap();
    assert_eq!(
        tasks.keys().collect::<Vec<_>>(),
        vec![&newer.id.to_string()],
        "{older:?} is outside"
    );
    assert!(tasks[&newer.id.to_string()].get("description").is_none());
    assert_eq!(counts.path, "/counts");
    assert_eq!(
        counts.value[repo.id.to_string()],
        json!({"live": 2, "archived": 1})
    );
}

#[tokio::test]
async fn changes_arrive_as_items_and_keep_the_counts_current() {
    let (events, db, _dir) = setup().await;
    let repo = create_project(&db, "repo").await;
    let first = task(&db, &repo, "first").await;
    let mut stream = events.stream_session_list_raw(window(10)).await.unwrap();
    let mut document = json!({});
    apply(&mut document, next_patch(&mut stream).await);
    let counts = format!("/counts/{}", repo.id);
    let item = |task: &TaskRecord| format!("/tasks/{}", task.id);

    let second = task(&db, &repo, "second").await;
    events.task_created(second.id).await;
    apply(&mut document, next_patch(&mut stream).await);
    let added = document.pointer(&item(&second)).unwrap();
    assert_eq!(added["title"], "second");
    assert!(added.get("description").is_none());
    assert_eq!(
        document.pointer(&counts),
        Some(&json!({"live": 2, "archived": 0}))
    );

    TaskRecord::update_title(db.pool(), first.id, "renamed".into(), None)
        .await
        .unwrap();
    events.task_changed(first.id).await;
    apply(&mut document, next_patch(&mut stream).await);
    assert_eq!(document.pointer(&item(&first)).unwrap()["title"], "renamed");

    TaskRecord::update_status(db.pool(), first.id, TaskStatus::Cancelled)
        .await
        .unwrap();
    events.task_changed(first.id).await;
    apply(&mut document, next_patch(&mut stream).await);
    assert!(document.pointer(&item(&first)).is_none());
    assert_eq!(
        document.pointer(&counts),
        Some(&json!({"live": 1, "archived": 1}))
    );

    TaskRecord::update_status(db.pool(), first.id, TaskStatus::Pending)
        .await
        .unwrap();
    events.task_changed(first.id).await;
    apply(&mut document, next_patch(&mut stream).await);
    assert!(document.pointer(&item(&first)).is_some());
    assert_eq!(
        document.pointer(&counts),
        Some(&json!({"live": 2, "archived": 0}))
    );
}

/// A deletion is published once it has committed, so the message that
/// removes the session already counts it out.
#[tokio::test]
async fn a_deletions_message_already_counts_the_session_out() {
    let (events, db, _dir) = setup().await;
    let repo = create_project(&db, "repo").await;
    task(&db, &repo, "kept").await;
    let doomed = task(&db, &repo, "doomed").await;
    let mut stream = events.stream_session_list_raw(window(10)).await.unwrap();
    let mut document = json!({});
    apply(&mut document, next_patch(&mut stream).await);
    let doomed_path = format!("/tasks/{}", doomed.id);
    let counts = format!("/counts/{}", repo.id);
    assert!(document.pointer(&doomed_path).is_some());
    assert_eq!(
        document.pointer(&counts),
        Some(&json!({"live": 2, "archived": 0}))
    );

    TaskRecord::delete(db.pool(), doomed.id).await.unwrap();
    events.task_removed(doomed.id, repo.id);
    apply(&mut document, next_patch(&mut stream).await);
    assert!(document.pointer(&doomed_path).is_none());
    assert_eq!(
        document.pointer(&counts),
        Some(&json!({"live": 1, "archived": 0}))
    );
}
