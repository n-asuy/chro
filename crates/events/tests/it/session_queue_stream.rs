//! A session's queue is part of what the app shows live: a message queued
//! from the composer, the terminal or by an agent must appear under the
//! session's composer without a reload, follow edits and reordering, and
//! leave it when it becomes a turn or is withdrawn. Every change resends the
//! whole queue, which is short and changes as a whole.

use super::support::{create_project, create_task, next_patch, replaced, setup, Messages};

use db::{
    models::{SessionQueueItem, TaskRecord},
    DBService,
};
use serde_json::{Map, Value};

async fn session(db: &DBService, title: &str) -> TaskRecord {
    let project = create_project(db, title).await;
    create_task(db, project.id, title).await
}

/// The queue a message sets: one `replace` of the whole `/session_queue`.
async fn next_queue(stream: &mut Messages) -> Map<String, Value> {
    let operations = next_patch(stream).await;
    let (path, queue) = replaced(&operations);
    assert_eq!(path, "/session_queue");
    queue.as_object().unwrap().clone()
}

fn ids(queue: &Map<String, Value>) -> Vec<String> {
    queue.keys().cloned().collect()
}

#[tokio::test]
async fn the_snapshot_holds_only_this_sessions_queue() {
    let (events, db, _dir) = setup().await;
    let mine = session(&db, "mine").await;
    let other = session(&db, "other").await;
    let (queued, _) = SessionQueueItem::enqueue(db.pool(), mine.id, "next", None)
        .await
        .unwrap();
    SessionQueueItem::enqueue(db.pool(), other.id, "elsewhere", None)
        .await
        .unwrap();

    let mut stream = events.stream_session_queue_raw(mine.id).await.unwrap();
    assert_eq!(
        ids(&next_queue(&mut stream).await),
        vec![queued.id.to_string()]
    );
}

#[tokio::test]
async fn queuing_and_taking_a_message_reach_the_session_live() {
    let (events, db, _dir) = setup().await;
    let task = session(&db, "live").await;
    let other = session(&db, "other").await;
    let mut stream = events.stream_session_queue_raw(task.id).await.unwrap();
    assert!(next_queue(&mut stream).await.is_empty());

    // Another session's queue never reaches this stream. The queue topic is
    // ordered, so this session's change, published after it, is the next
    // message only if the other was dropped.
    SessionQueueItem::enqueue(db.pool(), other.id, "elsewhere", None)
        .await
        .unwrap();
    events.queue_changed(other.id).await;
    let (item, _) = SessionQueueItem::enqueue(db.pool(), task.id, "next", None)
        .await
        .unwrap();
    events.queue_changed(task.id).await;
    let queue = next_queue(&mut stream).await;
    assert_eq!(ids(&queue), vec![item.id.to_string()]);
    assert_eq!(queue[&item.id.to_string()]["prompt"], "next");

    SessionQueueItem::remove(db.pool(), item.id).await.unwrap();
    events.queue_changed(task.id).await;
    assert!(next_queue(&mut stream).await.is_empty());
}

#[tokio::test]
async fn an_edit_or_a_new_order_reaches_the_session_live() {
    let (events, db, _dir) = setup().await;
    let task = session(&db, "mine").await;
    let mut stream = events.stream_session_queue_raw(task.id).await.unwrap();
    next_queue(&mut stream).await;

    let (first, _) = SessionQueueItem::enqueue(db.pool(), task.id, "one", None)
        .await
        .unwrap();
    events.queue_changed(task.id).await;
    next_queue(&mut stream).await;
    let (second, _) = SessionQueueItem::enqueue(db.pool(), task.id, "two", None)
        .await
        .unwrap();
    events.queue_changed(task.id).await;
    assert_eq!(next_queue(&mut stream).await.len(), 2);
    let (first_id, second_id) = (first.id.to_string(), second.id.to_string());

    SessionQueueItem::update_prompt(db.pool(), task.id, first.id, "one, revised")
        .await
        .unwrap();
    events.queue_changed(task.id).await;
    let edited = next_queue(&mut stream).await;
    assert_eq!(edited[&first_id]["prompt"], "one, revised");
    assert_eq!(edited[&second_id]["prompt"], "two");

    SessionQueueItem::move_to_front(db.pool(), task.id, second.id)
        .await
        .unwrap();
    events.queue_changed(task.id).await;
    let moved = next_queue(&mut stream).await;
    let seq = |id: &String| moved[id]["seq"].as_i64().unwrap();
    assert!(seq(&second_id) < seq(&first_id), "{moved:?}");
}
