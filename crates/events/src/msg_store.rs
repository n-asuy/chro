use std::{
    collections::VecDeque,
    sync::{Arc, RwLock, Weak},
};

use futures::{stream::BoxStream, StreamExt};
use json_patch::Patch;
use log_types::{fold_value_into, Fold, LogEntry, LogEntryPusher, PatchFolder};
use tokio::sync::broadcast::{self, error::RecvError};

const HISTORY_BYTES: usize = 32 * 1024 * 1024;
const LIVE_CAPACITY: usize = 1024;

/// What a subscriber of a [`MsgStore`] receives, in push order.
#[derive(Debug, Clone, PartialEq)]
pub enum Delivery {
    /// An entry. Entries the store folded (see [`log_types::PatchFolder`])
    /// arrive as the folded entry when a subscriber catches up.
    Entry(LogEntry),
    /// Entries this subscriber had not received are no longer retained
    /// (evicted from the bounded history, too large to keep, or broadcast
    /// without retention). Everything delivered after it is complete again.
    Gap,
}

struct StoredEntry {
    /// History position: contiguous within `history`, used by the folder.
    seq: u64,
    /// Cursor of the push that last wrote this entry (appended or folded).
    cursor: u64,
    entry: LogEntry,
    bytes: usize,
}

struct Inner {
    history: VecDeque<StoredEntry>,
    total_bytes: usize,
    next_seq: u64,
    /// Every push and broadcast takes the next cursor, retained or not.
    next_cursor: u64,
    /// The highest cursor of an entry that is no longer (or never was)
    /// retained. A subscriber starting at or below it has a gap.
    lost_through: Option<u64>,
    /// Folds a streaming entry's updates into its kept patch, so history holds
    /// the current conversation rather than every intermediate version of it.
    folder: PatchFolder,
}

impl Inner {
    fn position(&self, seq: u64) -> Option<usize> {
        let front = self.history.front()?.seq;
        let position = usize::try_from(seq.checked_sub(front)?).ok()?;
        (position < self.history.len()).then_some(position)
    }

    fn evict_to(&mut self, budget: usize) {
        while self.total_bytes > budget {
            let Some(front) = self.history.pop_front() else {
                break;
            };
            self.total_bytes = self.total_bytes.saturating_sub(front.bytes);
            self.folder.forget_before(front.seq + 1);
            self.lose(front.cursor);
        }
    }

    fn lose(&mut self, cursor: u64) {
        self.lost_through = Some(self.lost_through.map_or(cursor, |lost| lost.max(cursor)));
    }

    fn take_cursor(&mut self) -> u64 {
        let cursor = self.next_cursor;
        self.next_cursor += 1;
        cursor
    }

    /// The retained entries written at or after `from`, in history order,
    /// preceded by a gap when something written since `from` is gone.
    fn since(&self, from: u64) -> Vec<Delivery> {
        let gap = self.lost_through.is_some_and(|lost| lost >= from);
        gap.then_some(Delivery::Gap)
            .into_iter()
            .chain(
                self.history
                    .iter()
                    .filter(|stored| stored.cursor >= from)
                    .map(|stored| Delivery::Entry(stored.entry.clone())),
            )
            .collect()
    }
}

#[derive(Clone)]
struct Pushed {
    cursor: u64,
    entry: LogEntry,
}

struct Shared {
    inner: RwLock<Inner>,
    sender: broadcast::Sender<Pushed>,
}

/// In-memory log buffer that keeps a bounded history and delivers every
/// entry to its subscribers in push order.
///
/// A subscriber never silently loses an entry: one that falls behind the live
/// channel catches up from the history, and only an entry the history no
/// longer holds is reported as a [`Delivery::Gap`]. History (what a late
/// subscriber or reader starts from) folds superseded entry updates, see
/// [`log_types::PatchFolder`].
pub struct MsgStore {
    shared: Arc<Shared>,
}

impl MsgStore {
    pub fn new() -> Self {
        let (sender, _) = broadcast::channel(LIVE_CAPACITY);
        Self {
            shared: Arc::new(Shared {
                inner: RwLock::new(Inner {
                    history: VecDeque::with_capacity(128),
                    total_bytes: 0,
                    next_seq: 0,
                    next_cursor: 0,
                    lost_through: None,
                    folder: PatchFolder::new(),
                }),
                sender,
            }),
        }
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Inner> {
        self.shared.inner.write().unwrap_or_else(|e| e.into_inner())
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Inner> {
        self.shared.inner.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn push(&self, entry: LogEntry) {
        let bytes = entry.approx_bytes();
        // Retention and delivery happen under one lock, so a subscriber's
        // history snapshot and its live channel never overlap or leave a gap.
        let mut inner = self.write();
        let cursor = inner.take_cursor();
        if bytes > HISTORY_BYTES {
            // Delivered live, but one anomalous payload must not make the
            // bounded history exceed its contract.
            inner.lose(cursor);
            let _ = self.shared.sender.send(Pushed { cursor, entry });
            return;
        }
        let seq = inner.next_seq;

        if let LogEntry::JsonPatch(patch) = &entry {
            if let Fold::Into(earlier) = inner.folder.fold(patch, seq) {
                if let Some(position) = inner.position(earlier) {
                    let kept = &mut inner.history[position];
                    let previous_bytes = std::mem::replace(&mut kept.bytes, bytes);
                    kept.cursor = cursor;
                    if let LogEntry::JsonPatch(kept_patch) = &mut kept.entry {
                        fold_value_into(kept_patch, patch.clone());
                    }
                    inner.total_bytes = inner.total_bytes - previous_bytes + bytes;
                    inner.evict_to(HISTORY_BYTES);
                    let _ = self.shared.sender.send(Pushed { cursor, entry });
                    return;
                }
            }
        }

        inner.evict_to(HISTORY_BYTES - bytes);
        inner.total_bytes += bytes;
        inner.next_seq += 1;
        inner.history.push_back(StoredEntry {
            seq,
            cursor,
            entry: entry.clone(),
            bytes,
        });
        let _ = self.shared.sender.send(Pushed { cursor, entry });
    }

    /// Deliver `entry` to live subscribers without retaining it. For feeds
    /// whose subscribers rebuild their state elsewhere on a [`Delivery::Gap`].
    pub fn broadcast(&self, entry: LogEntry) {
        let mut inner = self.write();
        let cursor = inner.take_cursor();
        inner.lose(cursor);
        let _ = self.shared.sender.send(Pushed { cursor, entry });
    }

    pub fn push_patch(&self, patch: Patch) {
        self.push(LogEntry::from(patch));
    }

    pub fn push_session_id<S: Into<String>>(&self, data: S) {
        self.push(LogEntry::SessionId(data.into()));
    }

    pub fn history(&self) -> Vec<LogEntry> {
        self.read()
            .history
            .iter()
            .map(|stored| stored.entry.clone())
            .collect()
    }

    /// The cursor the next push takes: subscribing from it receives only
    /// what is pushed from now on.
    pub fn cursor(&self) -> u64 {
        self.read().next_cursor
    }

    /// Every entry written at or after cursor `from` that the history still
    /// holds, then every later entry as it is pushed. A subscriber that falls
    /// behind the live channel catches up from the history.
    pub fn subscribe_from(&self, from: u64) -> BoxStream<'static, Delivery> {
        let inner = self.read();
        let receiver = self.shared.sender.subscribe();
        let backlog = inner.since(from);
        let next = inner.next_cursor;
        drop(inner);
        let follower = Follower {
            shared: Arc::downgrade(&self.shared),
            receiver,
            next,
        };
        futures::stream::iter(backlog)
            .chain(futures::stream::unfold(follower, Follower::next_batch).flatten())
            .boxed()
    }

    /// The whole log from its start, then live entries. A gap is logged and
    /// skipped: for a reader that only renders what it receives there is
    /// nothing to rebuild.
    pub fn follow(&self) -> BoxStream<'static, LogEntry> {
        self.subscribe_from(0)
            .filter_map(|delivery| async move {
                match delivery {
                    Delivery::Entry(entry) => Some(entry),
                    Delivery::Gap => {
                        tracing::warn!("log subscriber missed entries the history no longer holds");
                        None
                    }
                }
            })
            .boxed()
    }
}

struct Follower {
    /// Weak, so a subscriber never keeps the channel open: the stream ends
    /// once the store is dropped.
    shared: Weak<Shared>,
    receiver: broadcast::Receiver<Pushed>,
    /// The cursor of the next entry this subscriber has not received.
    next: u64,
}

impl Follower {
    async fn next_batch(
        mut self,
    ) -> Option<(futures::stream::Iter<std::vec::IntoIter<Delivery>>, Self)> {
        loop {
            match self.receiver.recv().await {
                Ok(Pushed { cursor, entry }) => {
                    if cursor < self.next {
                        continue;
                    }
                    self.next = cursor + 1;
                    return Some((futures::stream::iter(vec![Delivery::Entry(entry)]), self));
                }
                Err(RecvError::Lagged(_)) => {
                    let shared = self.shared.upgrade()?;
                    let inner = shared.inner.read().unwrap_or_else(|e| e.into_inner());
                    self.receiver = shared.sender.subscribe();
                    let backlog = inner.since(self.next);
                    self.next = inner.next_cursor;
                    drop(inner);
                    return Some((futures::stream::iter(backlog), self));
                }
                Err(RecvError::Closed) => return None,
            }
        }
    }
}

impl Default for MsgStore {
    fn default() -> Self {
        Self::new()
    }
}

impl LogEntryPusher for MsgStore {
    fn push(&self, entry: LogEntry) {
        MsgStore::push(self, entry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stdout(n: usize) -> LogEntry {
        LogEntry::Stdout(format!("line {n}"))
    }

    fn entries(deliveries: &[Delivery]) -> Vec<LogEntry> {
        deliveries
            .iter()
            .filter_map(|delivery| match delivery {
                Delivery::Entry(entry) => Some(entry.clone()),
                Delivery::Gap => None,
            })
            .collect()
    }

    async fn take(stream: &mut BoxStream<'static, Delivery>, count: usize) -> Vec<Delivery> {
        let mut out = Vec::with_capacity(count);
        while out.len() < count {
            let next = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
                .await
                .expect("delivery")
                .expect("stream open");
            out.push(next);
        }
        out
    }

    #[test]
    fn push_and_history() {
        let store = MsgStore::new();
        store.push(LogEntry::Stdout("hello".into()));
        store.push(LogEntry::Stderr("err".into()));
        let history = store.history();
        assert_eq!(history.len(), 2);
    }

    fn entry_patch(op: &str, index: usize, content: &str) -> LogEntry {
        LogEntry::JsonPatch(serde_json::json!([{
            "op": op,
            "path": format!("/entries/{index}"),
            "value": { "content": content },
        }]))
    }

    /// Entries pushed while a subscriber attaches land in exactly one of its
    /// history snapshot or its live channel: none is lost or repeated.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn subscribing_during_pushes_sees_every_entry_once_in_order() {
        let store = Arc::new(MsgStore::new());
        let pusher = {
            let store = Arc::clone(&store);
            std::thread::spawn(move || {
                for n in 0..800 {
                    store.push(stdout(n));
                }
            })
        };
        let mut stream = store.subscribe_from(0);
        let received = take(&mut stream, 800).await;
        pusher.join().unwrap();

        assert_eq!(entries(&received), (0..800).map(stdout).collect::<Vec<_>>());
    }

    /// A subscriber that falls behind the live channel catches up from the
    /// history instead of dropping what it missed.
    #[tokio::test]
    async fn a_lagging_subscriber_catches_up_from_history() {
        let store = MsgStore::new();
        let mut stream = store.subscribe_from(store.cursor());
        let total = LIVE_CAPACITY * 3;
        for n in 0..total {
            store.push(stdout(n));
        }

        let received = take(&mut stream, total).await;
        assert!(!received.contains(&Delivery::Gap));
        assert_eq!(
            entries(&received),
            (0..total).map(stdout).collect::<Vec<_>>()
        );
    }

    /// Only entries the history no longer holds are reported missing.
    #[tokio::test]
    async fn entries_gone_from_history_are_reported_as_a_gap() {
        let store = MsgStore::new();
        let mut stream = store.subscribe_from(store.cursor());
        // Twice the history budget, in more entries than the live channel
        // holds: the subscriber lags and its oldest misses are evicted.
        let chunk = "x".repeat(HISTORY_BYTES / 512);
        for _ in 0..LIVE_CAPACITY + 1 {
            store.push(LogEntry::Stdout(chunk.clone()));
        }

        let first = take(&mut stream, 1).await;
        assert_eq!(first, vec![Delivery::Gap]);
    }

    #[tokio::test]
    async fn subscribing_from_the_cursor_receives_only_later_entries() {
        let store = MsgStore::new();
        store.push(stdout(0));
        let mut stream = store.subscribe_from(store.cursor());
        store.push(stdout(1));
        assert_eq!(take(&mut stream, 1).await, vec![Delivery::Entry(stdout(1))]);
    }

    /// An update folded into an entry a subscriber already passed still
    /// reaches it, live as the update and after a catch-up as the folded
    /// entry.
    #[tokio::test]
    async fn a_folded_update_reaches_a_subscriber_that_catches_up() {
        let store = MsgStore::new();
        store.push(entry_patch("add", 0, "a"));
        let mut stream = store.subscribe_from(store.cursor());
        for n in 0..LIVE_CAPACITY * 2 {
            store.push(entry_patch("replace", 0, &format!("a{n}")));
        }
        let last = format!("a{}", LIVE_CAPACITY * 2 - 1);

        let mut seen = Vec::new();
        loop {
            let delivery = take(&mut stream, 1).await.remove(0);
            seen.push(delivery.clone());
            if let Delivery::Entry(LogEntry::JsonPatch(patch)) = &delivery {
                if patch[0]["value"]["content"] == last.as_str() {
                    break;
                }
            }
        }
        assert!(!seen.contains(&Delivery::Gap));
    }

    #[test]
    fn history_folds_streaming_updates() {
        let store = MsgStore::new();
        store.push(LogEntry::Stdout("raw".into()));
        store.push(entry_patch("add", 0, ""));
        let mut output = String::new();
        for chunk in 0..1_000 {
            output.push_str(&format!("{chunk}\n"));
            store.push(entry_patch("replace", 0, &output));
        }

        assert_eq!(
            store.history(),
            vec![
                LogEntry::Stdout("raw".into()),
                entry_patch("add", 0, &output)
            ]
        );
    }

    #[test]
    fn history_bytes_track_the_folded_size() {
        let store = MsgStore::new();
        store.push(entry_patch("add", 0, &"x".repeat(1_000)));
        store.push(entry_patch("replace", 0, "short"));

        // Approximate: the folded patch is costed as the update that replaced
        // its value, not as the 1 000-byte original.
        let inner = store.read();
        assert_eq!(
            inner.total_bytes,
            entry_patch("replace", 0, "short").approx_bytes()
        );
    }

    #[test]
    fn update_of_an_evicted_entry_is_kept_as_its_own_patch() {
        let store = MsgStore::new();
        let big = "x".repeat(HISTORY_BYTES / 2);
        store.push(entry_patch("add", 0, "a"));
        store.push(entry_patch("add", 1, &big));
        store.push(entry_patch("add", 2, &big)); // evicts entries 0 and 1
        store.push(entry_patch("replace", 0, "a2"));
        store.push(entry_patch("replace", 0, "a3"));

        assert_eq!(
            store.history(),
            vec![entry_patch("add", 2, &big), entry_patch("replace", 0, "a3")]
        );
    }

    #[tokio::test]
    async fn broadcast_reaches_subscribers_without_entering_history() {
        let store = MsgStore::new();
        let mut stream = store.subscribe_from(store.cursor());

        store.broadcast(entry_patch("add", 0, "a"));

        assert!(store.history().is_empty());
        assert_eq!(
            take(&mut stream, 1).await,
            vec![Delivery::Entry(entry_patch("add", 0, "a"))]
        );
        // A later subscriber from the start knows it cannot see it.
        let mut late = store.subscribe_from(0);
        assert_eq!(take(&mut late, 1).await, vec![Delivery::Gap]);
    }

    #[tokio::test]
    async fn oversized_entry_is_delivered_live_but_not_retained() {
        let store = MsgStore::new();
        let mut stream = store.subscribe_from(store.cursor());
        store.push(LogEntry::Stdout("x".repeat(HISTORY_BYTES + 1)));
        assert!(store.history().is_empty());
        assert!(matches!(
            take(&mut stream, 1).await.as_slice(),
            [Delivery::Entry(LogEntry::Stdout(value))] if value.len() == HISTORY_BYTES + 1
        ));
    }

    #[tokio::test]
    async fn the_stream_ends_when_the_store_is_dropped() {
        let store = MsgStore::new();
        store.push(stdout(0));
        let mut stream = store.follow();
        drop(store);
        assert_eq!(stream.next().await, Some(stdout(0)));
        assert_eq!(stream.next().await, None);
    }
}
