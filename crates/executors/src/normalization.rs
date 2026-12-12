//! One entry processor and batch driver for live and persisted agent logs.
//!
//! Protocol normalizers own their conversation state. The drivers differ only
//! in where entries come from and where emissions go: replay retains a folded
//! log, while live publishes the same emissions to the message store.

use std::sync::Arc;

use events::MsgStore;
use futures::StreamExt;
use json_patch::Patch;
use log_types::{LogEntry, ReplayLog};

/// A protocol normalizer's observable output.
pub enum Emit {
    Patch(Patch),
    SessionId(String),
}

impl From<Emit> for LogEntry {
    fn from(emit: Emit) -> Self {
        match emit {
            Emit::Patch(patch) => patch.into(),
            Emit::SessionId(id) => Self::SessionId(id),
        }
    }
}

/// Stateful interpretation of one agent dialect.
pub trait Normalizer: Send + 'static {
    fn process(&mut self, entry: &LogEntry) -> Vec<Emit>;

    /// Materialize updates accumulated during a burst of raw entries. This
    /// avoids rebuilding a whole command-output patch for every output byte.
    fn flush(&mut self) -> Vec<Emit> {
        Vec::new()
    }
}

/// The maximum number of ready entries interpreted before publishing updates.
const BATCH_SIZE: usize = 128;

/// An entry's origin determines whether the live sink must publish it.
/// Existing metadata is retained during replay and is already in the live
/// store, including session markers previously emitted by the normalizer.
pub enum Output {
    Generated(Emit),
    Existing(LogEntry),
}

impl From<Output> for LogEntry {
    fn from(output: Output) -> Self {
        match output {
            Output::Generated(emit) => emit.into(),
            Output::Existing(entry) => entry,
        }
    }
}

/// Common ordering and terminal handling for both drivers.
pub struct Driver<N> {
    normalizer: N,
    finished: bool,
}

impl<N: Normalizer> Driver<N> {
    pub fn new(normalizer: N) -> Self {
        Self {
            normalizer,
            finished: false,
        }
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn process_batch(&mut self, entries: &[LogEntry]) -> Vec<Output> {
        if self.finished {
            return Vec::new();
        }
        let mut output = Vec::new();
        for entry in entries {
            if self.finished {
                break;
            }
            match entry {
                LogEntry::Finished => {
                    self.finished = true;
                    break;
                }
                LogEntry::SessionId(id) => {
                    output.push(Output::Existing(LogEntry::SessionId(id.clone())));
                }
                _ => {
                    let emissions = self.normalizer.process(entry);
                    output.extend(emissions.into_iter().map(Output::Generated));
                }
            }
        }
        let emissions = self.normalizer.flush();
        output.extend(emissions.into_iter().map(Output::Generated));
        if self.finished {
            output.push(Output::Existing(LogEntry::Finished));
        }
        output
    }
}

/// Publish normalized emissions until the raw log ends. Ready entries are
/// batched without waiting for another entry, so partial output remains live.
pub fn live<N: Normalizer>(normalizer: N, store: Arc<MsgStore>) -> tokio::task::JoinHandle<()> {
    let mut batches = store.follow().ready_chunks(BATCH_SIZE);
    tokio::spawn(async move {
        let mut driver = Driver::new(normalizer);
        while let Some(entries) = batches.next().await {
            for output in driver.process_batch(&entries) {
                if let Output::Generated(emission) = output {
                    store.push(emission.into());
                }
            }
            if driver.is_finished() {
                break;
            }
        }
    })
}

/// Reconstruct a folded log with the same processor and bounded batches.
pub fn replay<N: Normalizer>(normalizer: N, entries: &[LogEntry]) -> Vec<LogEntry> {
    let mut driver = Driver::new(normalizer);
    let mut result = ReplayLog::new();
    for batch in entries.chunks(BATCH_SIZE) {
        for entry in driver.process_batch(batch) {
            result.push(entry.into());
        }
        if driver.is_finished() {
            break;
        }
    }
    result.into_entries()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    struct SessionNormalizer;

    impl Normalizer for SessionNormalizer {
        fn process(&mut self, entry: &LogEntry) -> Vec<Emit> {
            match entry {
                LogEntry::Stdout(id) => vec![Emit::SessionId(id.clone())],
                _ => Vec::new(),
            }
        }
    }

    #[tokio::test]
    async fn session_markers_preserve_repeated_transitions_without_live_echo() {
        let entries = vec![
            LogEntry::SessionId("a".into()),
            LogEntry::Stdout("b".into()),
            LogEntry::Stdout("a".into()),
            LogEntry::Finished,
        ];
        let replay = assert_live_replay(&entries, || SessionNormalizer).await;
        let ids: Vec<_> = replay
            .iter()
            .filter_map(|entry| match entry {
                LogEntry::SessionId(id) => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(ids, ["a", "b", "a"]);

        let store = Arc::new(MsgStore::new());
        let mut subscription = store.follow();
        let task = live(SessionNormalizer, store.clone());
        for id in ["a", "b", "a"] {
            store.push(LogEntry::Stdout(id.into()));
        }
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            let mut ids = Vec::new();
            while ids.len() < 3 {
                if let LogEntry::SessionId(id) = subscription.next().await.unwrap() {
                    ids.push(id);
                }
            }
            assert_eq!(ids, ["a", "b", "a"]);
        })
        .await
        .expect("session markers were lost");
        store.push(LogEntry::Finished);
        task.await.unwrap();
        let count = store
            .history()
            .iter()
            .filter(|entry| matches!(entry, LogEntry::SessionId(_)))
            .count();
        assert_eq!(count, 3, "the live normalizer echoed its own markers");
    }

    /// Compare the observable conversation and session markers across real
    /// live and replay transports, allowing folded intermediate patches.
    pub(crate) async fn assert_live_replay<N: Normalizer>(
        entries: &[LogEntry],
        mut normalizer: impl FnMut() -> N,
    ) -> Vec<LogEntry> {
        let store = Arc::new(MsgStore::new());
        for entry in entries {
            store.push(entry.clone());
        }
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            live(normalizer(), store.clone()),
        )
        .await
        .expect("normalizer did not stop at Finished")
        .expect("normalizer task failed");
        let live = store.history();
        let replayed = replay(normalizer(), entries);
        let snapshot = |entries: &[LogEntry]| {
            let mut value = serde_json::json!({"entries": []});
            for entry in entries {
                if let LogEntry::JsonPatch(patch) = entry {
                    let patch: Patch = serde_json::from_value(patch.clone()).unwrap();
                    json_patch::patch(&mut value, &patch).unwrap();
                }
            }
            value
        };
        let ids = |entries: &[LogEntry]| {
            entries
                .iter()
                .filter_map(|entry| match entry {
                    LogEntry::SessionId(id) => Some(id.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(snapshot(&live), snapshot(&replayed));
        assert_eq!(ids(&live), ids(&replayed));
        replayed
    }
}
