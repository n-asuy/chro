//! The cross-project task stream the desktop and phone sidebars follow: its
//! snapshot carries only unarchived sessions, so its size follows the live
//! work and not the history; every change to a session, its creation
//! included, arrives as a `replace` with its sidebar value; an archive
//! arrives as the archived session and a deletion as a removal.

use super::support::{
    apply, create_project, create_task, next_patch, next_value, replaced, setup, snapshot_document,
    Messages,
};

use db::{
    models::TaskRecord,
    types::{ArchiveReason, TaskStatus},
};
use json_patch::{Patch, PatchOperation};
use serde_json::{json, Value};

fn path(task: &TaskRecord) -> String {
    format!("/tasks/{}", task.id)
}

#[tokio::test]
async fn archived_sessions_stay_out_of_the_snapshot() {
    let (events, db, _dir) = setup().await;
    let repo = create_project(&db, "repo").await;
    let live = create_task(&db, repo.id, "live").await;
    let archived = create_task(&db, repo.id, "archived").await;
    TaskRecord::update_status(db.pool(), archived.id, TaskStatus::Cancelled)
        .await
        .unwrap();

    let mut stream = events.stream_all_tasks_raw().await.unwrap();
    let document = snapshot_document(&mut stream, json!({ "tasks": {} })).await;
    assert!(document.pointer(&path(&live)).is_some());
    assert!(
        document.pointer(&path(&archived)).is_none(),
        "the snapshot holds only unarchived sessions: {document}"
    );

    TaskRecord::update_status(db.pool(), archived.id, TaskStatus::Pending)
        .await
        .unwrap();
    events.task_changed(archived.id).await;
    let operations = next_patch(&mut stream).await;
    let (changed, value) = replaced(&operations);
    assert_eq!(changed, path(&archived));
    assert_eq!(value["status"], "pending");
    assert_eq!(value["title"], "archived");
}

/// A new session is a `replace` too, carrying the sidebar value: no
/// description, which no sidebar reads.
#[tokio::test]
async fn a_created_session_arrives_as_its_sidebar_value() {
    let (events, db, _dir) = setup().await;
    let repo = create_project(&db, "repo").await;
    let mut stream = events.stream_all_tasks_raw().await.unwrap();
    snapshot_document(&mut stream, json!({ "tasks": {} })).await;

    let created = TaskRecord::new(repo.id, "created", Some("a long prompt".repeat(100)));
    created.insert(db.pool()).await.unwrap();
    events.task_created(created.id).await;

    let operations = next_patch(&mut stream).await;
    let (changed, value) = replaced(&operations);
    assert_eq!(changed, path(&created));
    assert_eq!(value["title"], "created");
    assert_eq!(value["project_id"], repo.id.to_string());
    assert_eq!(value["description"], Value::Null);
}

/// Every archive, one a person made or one chro made after a merge, reaches
/// the sidebar as the archived session with its reason, so clients can tell
/// it from a deletion and close what the session had open.
#[tokio::test]
async fn every_archive_arrives_as_the_archived_session_with_its_reason() {
    let (events, db, _dir) = setup().await;
    let repo = create_project(&db, "repo").await;
    let by_hand = create_task(&db, repo.id, "by hand").await;
    let merged = create_task(&db, repo.id, "merged").await;
    let mut stream = events.stream_all_tasks_raw().await.unwrap();
    let document = snapshot_document(&mut stream, json!({ "tasks": {} })).await;
    assert!(document.pointer(&path(&by_hand)).is_some());
    assert!(document.pointer(&path(&merged)).is_some());

    TaskRecord::update_status(db.pool(), by_hand.id, TaskStatus::Cancelled)
        .await
        .unwrap();
    events.task_changed(by_hand.id).await;
    TaskRecord::archive(db.pool(), merged.id, ArchiveReason::Merged)
        .await
        .unwrap();
    events.task_changed(merged.id).await;

    for (task, reason) in [(&by_hand, "manual"), (&merged, "merged")] {
        let operations = next_patch(&mut stream).await;
        let (changed, value) = replaced(&operations);
        assert_eq!(changed, path(task));
        assert_eq!(value["status"], "cancelled");
        assert_eq!(value["archive_reason"], reason);
    }
}

/// A deleted session leaves as a removal, never as an archived row.
#[tokio::test]
async fn a_deletion_arrives_as_a_removal() {
    let (events, db, _dir) = setup().await;
    let repo = create_project(&db, "repo").await;
    let doomed = create_task(&db, repo.id, "doomed").await;
    let mut stream = events.stream_all_tasks_raw().await.unwrap();
    let mut document = snapshot_document(&mut stream, json!({ "tasks": {} })).await;
    assert!(document.pointer(&path(&doomed)).is_some());

    TaskRecord::delete(db.pool(), doomed.id).await.unwrap();
    events.task_removed(doomed.id, repo.id);

    let operations = next_patch(&mut stream).await;
    assert!(
        matches!(operations.as_slice(), [PatchOperation::Remove(remove)] if remove.path == path(&doomed)),
        "{operations:?}"
    );
    apply(&mut document, operations);
    assert!(document.pointer(&path(&doomed)).is_none());
}

/// The snapshot read part by part, until the document no longer waits for
/// parts: the size of each message as sent, and the document they build.
async fn snapshot_parts(stream: &mut Messages) -> (Vec<usize>, Value) {
    let mut sizes = Vec::new();
    let mut document = json!({ "tasks": {} });
    loop {
        let message = next_value(stream).await;
        sizes.push(message.to_string().len());
        apply(
            &mut document,
            serde_json::from_value::<Patch>(message).unwrap().0,
        );
        if document.pointer(log_types::SNAPSHOT_PENDING_PATH).is_none() {
            return (sizes, document);
        }
    }
}

#[tokio::test]
async fn a_long_sidebar_arrives_in_bounded_messages() {
    let (events, db, _dir) = setup().await;
    let repo = create_project(&db, "repo").await;
    let title = "t".repeat(3_000);
    for _ in 0..600 {
        create_task(&db, repo.id, &title).await;
    }

    let mut stream = events.stream_all_tasks_raw().await.unwrap();
    let (sizes, document) = snapshot_parts(&mut stream).await;
    assert!(sizes.len() > 1, "1.8 MB of sessions is sent in parts");
    for size in sizes {
        assert!(size <= 2 * log_types::SNAPSHOT_PART_BYTES);
    }
    assert_eq!(document["tasks"].as_object().unwrap().len(), 600);
}

#[tokio::test]
async fn one_huge_session_cannot_outgrow_a_message() {
    let (events, db, _dir) = setup().await;
    let repo = create_project(&db, "repo").await;
    let huge = TaskRecord::new(repo.id, "a".repeat(20 << 20), Some("d".repeat(20 << 20)));
    huge.insert(db.pool()).await.unwrap();

    let mut stream = events.stream_all_tasks_raw().await.unwrap();
    let (sizes, document) = snapshot_parts(&mut stream).await;
    for size in sizes {
        assert!(size <= log_types::SNAPSHOT_PART_BYTES);
    }
    let item = &document["tasks"][huge.id.to_string()];
    assert!(
        item.get("description").is_none_or(Value::is_null),
        "the sidebar has no use for it"
    );
    assert!(!item["title"].as_str().unwrap().is_empty());

    TaskRecord::update_title(db.pool(), huge.id, "b".repeat(20 << 20), None)
        .await
        .unwrap();
    events.task_changed(huge.id).await;
    let change = next_value(&mut stream).await.to_string();
    assert!(change.contains(&path(&huge)));
    assert!(change.contains("bbbb"));
    assert!(change.len() <= log_types::SNAPSHOT_PART_BYTES);
}
