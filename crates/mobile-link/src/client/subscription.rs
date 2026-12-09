//! The reader's side of a subscription: a bounded queue of events that the
//! link's subscription task fills. Past either bound the queue empties and the
//! subscription starts over, so the reader continues from `Started` and a
//! fresh snapshot instead of from a gap.
use super::error::LinkError;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

/// One event of a subscription.
#[derive(Clone, Debug, PartialEq)]
pub enum StreamEvent {
    /// The subscription is live on a (new) connection; a fresh snapshot
    /// follows, so state built from earlier messages should be replaced.
    Started,
    /// One message of the stream, as the desktop's `/streams/*` WebSocket sends it.
    Message(Value),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Pushed {
    Delivered,
    /// The reader fell behind; the queue was emptied.
    Overflowed,
    /// The reader is gone.
    Closed,
}

struct QueueState {
    events: VecDeque<(StreamEvent, usize)>,
    bytes: usize,
    /// `Some(None)` finished normally, `Some(Some(e))` failed.
    end: Option<Option<LinkError>>,
    reader_gone: bool,
}

pub(crate) struct EventQueue {
    max_events: usize,
    max_bytes: usize,
    state: Mutex<QueueState>,
    readable: Notify,
    gone: Notify,
}

impl EventQueue {
    pub fn new(max_events: usize, max_bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            max_events,
            max_bytes,
            state: Mutex::new(QueueState {
                events: VecDeque::new(),
                bytes: 0,
                end: None,
                reader_gone: false,
            }),
            readable: Notify::new(),
            gone: Notify::new(),
        })
    }

    pub fn push(&self, event: StreamEvent) -> Pushed {
        let size = match &event {
            StreamEvent::Started => 0,
            StreamEvent::Message(v) => approximate_size(v),
        };
        let mut state = self.state.lock().unwrap();
        if state.reader_gone || state.end.is_some() {
            return Pushed::Closed;
        }
        if state.events.len() + 1 > self.max_events || state.bytes + size > self.max_bytes {
            state.events.clear();
            state.bytes = 0;
            return Pushed::Overflowed;
        }
        state.bytes += size;
        state.events.push_back((event, size));
        drop(state);
        self.readable.notify_one();
        Pushed::Delivered
    }

    pub fn finish(&self, error: Option<LinkError>) {
        let mut state = self.state.lock().unwrap();
        if state.end.is_none() {
            state.end = Some(error);
        }
        drop(state);
        self.readable.notify_one();
    }

    pub fn is_reader_gone(&self) -> bool {
        self.state.lock().unwrap().reader_gone
    }

    /// Resolves once the reader has dropped its `Subscription`.
    pub async fn reader_gone(&self) {
        loop {
            let notified = self.gone.notified();
            if self.is_reader_gone() {
                return;
            }
            notified.await;
        }
    }
}

/// A live subscription. Events arrive in order; the iteration ends with
/// `None` when the desktop ends the stream, or with the link's error.
/// Dropping it unsubscribes.
pub struct Subscription {
    queue: Arc<EventQueue>,
}

impl Subscription {
    pub(crate) fn new(queue: Arc<EventQueue>) -> Self {
        Self { queue }
    }

    pub async fn next(&mut self) -> Option<Result<StreamEvent, LinkError>> {
        loop {
            let notified = self.queue.readable.notified();
            {
                let mut state = self.queue.state.lock().unwrap();
                if let Some((event, size)) = state.events.pop_front() {
                    state.bytes -= size;
                    return Some(Ok(event));
                }
                match &state.end {
                    Some(None) => return None,
                    Some(Some(error)) => return Some(Err(error.clone())),
                    None => {}
                }
            }
            notified.await;
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.queue.state.lock().unwrap().reader_gone = true;
        self.queue.gone.notify_waiters();
        self.queue.gone.notify_one();
    }
}

/// Bytes a JSON value takes as text, near enough to bound memory without
/// serializing it again.
pub(crate) fn approximate_size(value: &Value) -> usize {
    match value {
        Value::Null | Value::Bool(_) => 5,
        Value::Number(_) => 12,
        Value::String(s) => s.len() + 2,
        Value::Array(items) => 2 + items.iter().map(|v| approximate_size(v) + 1).sum::<usize>(),
        Value::Object(map) => {
            2 + map
                .iter()
                .map(|(k, v)| k.len() + 4 + approximate_size(v))
                .sum::<usize>()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn events_arrive_in_order_then_the_end() {
        let queue = EventQueue::new(10, 1024);
        let mut subscription = Subscription::new(queue.clone());
        assert_eq!(queue.push(StreamEvent::Started), Pushed::Delivered);
        assert_eq!(
            queue.push(StreamEvent::Message(json!({"a": 1}))),
            Pushed::Delivered
        );
        queue.finish(Some(LinkError::Stopped));
        assert_eq!(subscription.next().await, Some(Ok(StreamEvent::Started)));
        assert_eq!(
            subscription.next().await,
            Some(Ok(StreamEvent::Message(json!({"a": 1}))))
        );
        assert_eq!(subscription.next().await, Some(Err(LinkError::Stopped)));
    }

    #[test]
    fn overflow_empties_the_queue() {
        let queue = EventQueue::new(2, 1024);
        let _subscription = Subscription::new(queue.clone());
        assert_eq!(queue.push(StreamEvent::Started), Pushed::Delivered);
        assert_eq!(
            queue.push(StreamEvent::Message(json!(1))),
            Pushed::Delivered
        );
        assert_eq!(
            queue.push(StreamEvent::Message(json!(2))),
            Pushed::Overflowed
        );
        assert_eq!(queue.push(StreamEvent::Started), Pushed::Delivered);
        let bytes = EventQueue::new(10, 20);
        let _reader = Subscription::new(bytes.clone());
        assert_eq!(
            bytes.push(StreamEvent::Message(json!("x".repeat(30)))),
            Pushed::Overflowed
        );
    }

    #[tokio::test]
    async fn dropping_the_reader_closes_the_queue() {
        let queue = EventQueue::new(10, 1024);
        let subscription = Subscription::new(queue.clone());
        let waiter = tokio::spawn({
            let queue = queue.clone();
            async move { queue.reader_gone().await }
        });
        drop(subscription);
        waiter.await.unwrap();
        assert_eq!(queue.push(StreamEvent::Started), Pushed::Closed);
    }
}
