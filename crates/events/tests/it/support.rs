//! Fixtures shared by the stream tests: a database with an event service on
//! it, and readers that turn stream messages into patches and documents.

use std::time::Duration;

use db::{
    models::{ProjectRecord, TaskRecord},
    DBService,
};
use events::EventService;
use futures::{stream::BoxStream, StreamExt};
use json_patch::{AddOperation, Patch, PatchOperation};
use log_types::LogEntry;
use serde_json::Value;
use uuid::Uuid;

pub type Messages = BoxStream<'static, Result<LogEntry, std::io::Error>>;

pub async fn setup() -> (EventService, DBService, tempfile::TempDir) {
    let temp = tempfile::tempdir().unwrap();
    let db = DBService::new_with_path(temp.path().join("test.db"))
        .await
        .unwrap();
    (EventService::new(db.clone()), db, temp)
}

pub async fn create_project(db: &DBService, name: &str) -> ProjectRecord {
    let project = ProjectRecord::new(name, format!("/tmp/{name}"));
    project.insert(db.pool()).await.unwrap();
    project
}

pub async fn create_task(db: &DBService, project_id: Uuid, title: &str) -> TaskRecord {
    let task = TaskRecord::new(project_id, title, None);
    task.insert(db.pool()).await.unwrap();
    task
}

/// The next message, which must be a patch, as sent.
pub async fn next_value(stream: &mut Messages) -> Value {
    let entry = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("a message within 5s")
        .expect("the stream is open")
        .expect("no stream error");
    match entry {
        LogEntry::JsonPatch(patch) => patch,
        other => panic!("expected a patch, got {other:?}"),
    }
}

/// The next message's operations.
pub async fn next_patch(stream: &mut Messages) -> Vec<PatchOperation> {
    serde_json::from_value::<Patch>(next_value(stream).await)
        .unwrap()
        .0
}

/// The path and value of a patch that is one `add`.
pub fn added(operations: &[PatchOperation]) -> (&str, &Value) {
    match operations {
        [PatchOperation::Add(add)] => (&add.path, &add.value),
        other => panic!("expected one add, got {other:?}"),
    }
}

/// The path and value of a patch that is one `replace`.
pub fn replaced(operations: &[PatchOperation]) -> (&str, &Value) {
    match operations {
        [PatchOperation::Replace(replace)] => (&replace.path, &replace.value),
        other => panic!("expected one replace, got {other:?}"),
    }
}

/// Applies `operations` as a client document does: removing a member it
/// never held is a no-op, and replacing one it lacks sets it.
pub fn apply(document: &mut Value, operations: Vec<PatchOperation>) {
    for operation in operations {
        let operation = match operation {
            PatchOperation::Remove(remove) if document.pointer(&remove.path).is_none() => continue,
            PatchOperation::Replace(replace) if document.pointer(&replace.path).is_none() => {
                PatchOperation::Add(AddOperation {
                    path: replace.path,
                    value: replace.value,
                })
            }
            operation => operation,
        };
        json_patch::patch(document, &[operation]).unwrap();
    }
}

/// The document a stream's snapshot builds on `root`, read part by part
/// until no part is pending.
pub async fn snapshot_document(stream: &mut Messages, root: Value) -> Value {
    let mut document = root;
    loop {
        apply(&mut document, next_patch(stream).await);
        if document.pointer(log_types::SNAPSHOT_PENDING_PATH).is_none() {
            return document;
        }
    }
}
