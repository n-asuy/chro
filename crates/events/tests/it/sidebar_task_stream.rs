//! The cross-project task stream the desktop and phone sidebars follow: its
//! snapshot carries only unarchived sessions, so its size follows the live
//! work and not the history; an archive arrives as the archived session and
//! a deletion as a removal.

use super::support::setup;
use std::time::Duration;

use db::{
    models::{ProjectRecord, TaskRecord},
    types::{ArchiveReason, TaskStatus},
    DBService,
};
use futures::{stream::BoxStream, StreamExt};
use json_patch::{Patch, PatchOperation};
use log_types::LogEntry;
use serde_json::{json, Value};

type Messages = BoxStream<'static, Result<LogEntry, std::io::Error>>;

async fn session(db: &DBService, project: &ProjectRecord, title: &str) -> TaskRecord {
    let task = TaskRecord::new(project.id, title, None);
    task.insert(db.pool()).await.unwrap();
    task
}

/// Applies messages until `done` holds. Removing a session the subscriber
/// never held is a no-op, as it is for the client document.
async fn fold_until(stream: &mut Messages, document: &mut Value, done: impl Fn(&Value) -> bool) {
    while !done(document) {
        let entry = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("a message")
            .expect("the stream is open")
            .expect("no error");
        let LogEntry::JsonPatch(patch) = entry else {
            continue;
        };
        let patch: Patch = serde_json::from_value(patch).unwrap();
        for operation in patch.0 {
            if let PatchOperation::Remove(remove) = &operation {
                if document.pointer(&remove.path).is_none() {
                    continue;
                }
            }
            if let PatchOperation::Replace(replace) = &operation {
                if document.pointer(&replace.path).is_none() {
                    json_patch::patch(
                        document,
                        &[PatchOperation::Add(json_patch::AddOperation {
                            path: replace.path.clone(),
                            value: replace.value.clone(),
                        })],
                    )
                    .unwrap();
                    continue;
                }
            }
            json_patch::patch(document, &[operation]).unwrap();
        }
    }
}

#[tokio::test]
async fn archived_sessions_stay_out_of_the_snapshot() {
    let (events, db, _dir) = setup().await;
    let repo = ProjectRecord::ensure_with_name_hint(db.pool(), "/tmp/repo", Some("repo"))
        .await
        .unwrap();
    let live = session(&db, &repo, "live").await;
    let archived = session(&db, &repo, "archived").await;
    TaskRecord::update_status(db.pool(), archived.id, TaskStatus::Cancelled)
        .await
        .unwrap();
    let path = |task: &TaskRecord| format!("/tasks/{}", task.id);

    let mut stream = events.stream_all_tasks_raw().await.unwrap();
    let mut document = json!({ "tasks": {} });
    fold_until(&mut stream, &mut document, |doc| {
        doc.pointer(&path(&live)).is_some()
    })
    .await;
    assert!(
        document.pointer(&path(&archived)).is_none(),
        "the snapshot holds only unarchived sessions: {document}"
    );

    TaskRecord::update_status(db.pool(), archived.id, TaskStatus::Pending)
        .await
        .unwrap();
    fold_until(&mut stream, &mut document, |doc| {
        doc.pointer(&path(&archived))
            .is_some_and(|task| task["status"] == "pending")
    })
    .await;
    assert_eq!(
        document.pointer(&path(&archived)).unwrap()["title"],
        "archived"
    );
}

/// Every archive, one a person made or one chro made after a merge, reaches
/// the sidebar as the archived session with its reason, so clients can tell
/// it from a deletion and close what the session had open.
#[tokio::test]
async fn every_archive_arrives_as_the_archived_session_with_its_reason() {
    let (events, db, _dir) = setup().await;
    let repo = ProjectRecord::ensure_with_name_hint(db.pool(), "/tmp/repo", Some("repo"))
        .await
        .unwrap();
    let by_hand = session(&db, &repo, "by hand").await;
    let merged = session(&db, &repo, "merged").await;
    let path = |task: &TaskRecord| format!("/tasks/{}", task.id);

    let mut stream = events.stream_all_tasks_raw().await.unwrap();
    let mut document = json!({ "tasks": {} });
    fold_until(&mut stream, &mut document, |doc| {
        doc.pointer(&path(&by_hand)).is_some() && doc.pointer(&path(&merged)).is_some()
    })
    .await;

    TaskRecord::update_status(db.pool(), by_hand.id, TaskStatus::Cancelled)
        .await
        .unwrap();
    TaskRecord::archive(db.pool(), merged.id, ArchiveReason::Merged)
        .await
        .unwrap();
    fold_until(&mut stream, &mut document, |doc| {
        [&by_hand, &merged].iter().all(|task| {
            doc.pointer(&path(task))
                .is_some_and(|task| task["status"] == "cancelled")
        })
    })
    .await;
    assert_eq!(
        document.pointer(&path(&by_hand)).unwrap()["archive_reason"],
        "manual"
    );
    assert_eq!(
        document.pointer(&path(&merged)).unwrap()["archive_reason"],
        "merged"
    );
}

/// A deleted session leaves as a removal, never as an archived row.
#[tokio::test]
async fn a_deletion_arrives_as_a_removal() {
    let (events, db, _dir) = setup().await;
    let repo = ProjectRecord::ensure_with_name_hint(db.pool(), "/tmp/repo", Some("repo"))
        .await
        .unwrap();
    let doomed = session(&db, &repo, "doomed").await;
    let path = format!("/tasks/{}", doomed.id);

    let mut stream = events.stream_all_tasks_raw().await.unwrap();
    let mut document = json!({ "tasks": {} });
    fold_until(&mut stream, &mut document, |doc| {
        doc.pointer(&path).is_some()
    })
    .await;

    TaskRecord::delete(db.pool(), doomed.id).await.unwrap();
    fold_until(&mut stream, &mut document, |doc| {
        doc.pointer(&path).is_none()
    })
    .await;
}

/// The snapshot's messages, until the document no longer waits for parts.
async fn snapshot_messages(stream: &mut Messages) -> Vec<Value> {
    let mut messages = Vec::new();
    let mut document = json!({ "tasks": {} });
    loop {
        let entry = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("a message")
            .expect("the stream is open")
            .expect("no error");
        let LogEntry::JsonPatch(patch) = entry else {
            continue;
        };
        let parsed: Patch = serde_json::from_value(patch.clone()).unwrap();
        json_patch::patch(&mut document, &parsed).unwrap();
        messages.push(patch);
        if document.pointer(log_types::SNAPSHOT_PENDING_PATH).is_none() {
            return messages;
        }
    }
}

#[tokio::test]
async fn a_long_sidebar_arrives_in_bounded_messages() {
    let (events, db, _dir) = setup().await;
    let repo = ProjectRecord::ensure_with_name_hint(db.pool(), "/tmp/repo", Some("repo"))
        .await
        .unwrap();
    let title = "t".repeat(3_000);
    for _ in 0..600 {
        session(&db, &repo, &title).await;
    }

    let mut stream = events.stream_all_tasks_raw().await.unwrap();
    let messages = snapshot_messages(&mut stream).await;
    assert!(messages.len() > 1, "1.8 MB of sessions is sent in parts");
    for message in &messages {
        assert!(message.to_string().len() <= 2 * log_types::SNAPSHOT_PART_BYTES);
    }
    let mut document = json!({ "tasks": {} });
    for message in messages {
        let patch: Patch = serde_json::from_value(message).unwrap();
        json_patch::patch(&mut document, &patch).unwrap();
    }
    assert_eq!(document["tasks"].as_object().unwrap().len(), 600);
}

#[tokio::test]
async fn one_huge_session_cannot_outgrow_a_message() {
    let (events, db, _dir) = setup().await;
    let repo = ProjectRecord::ensure_with_name_hint(db.pool(), "/tmp/repo", Some("repo"))
        .await
        .unwrap();
    let huge = TaskRecord::new(repo.id, "a".repeat(20 << 20), Some("d".repeat(20 << 20)));
    huge.insert(db.pool()).await.unwrap();

    let mut stream = events.stream_all_tasks_raw().await.unwrap();
    let messages = snapshot_messages(&mut stream).await;
    for message in &messages {
        assert!(message.to_string().len() <= log_types::SNAPSHOT_PART_BYTES);
    }
    let mut document = json!({ "tasks": {} });
    for message in messages {
        let patch: Patch = serde_json::from_value(message).unwrap();
        json_patch::patch(&mut document, &patch).unwrap();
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
    let path = format!("/tasks/{}", huge.id);
    // The stream subscribes before it reads its snapshot, so the insert's own
    // change can still arrive after the snapshot. Every change to the session
    // must fit a message; the rename is the one that ends the wait.
    loop {
        let entry = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("a message")
            .expect("the stream is open")
            .expect("no error");
        let LogEntry::JsonPatch(patch) = entry else {
            continue;
        };
        let patch = patch.to_string();
        if !patch.contains(&path) {
            continue;
        }
        assert!(patch.len() <= log_types::SNAPSHOT_PART_BYTES);
        if patch.contains("bbbb") {
            break;
        }
    }
}
