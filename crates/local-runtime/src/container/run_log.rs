//! A live run's log.
//!
//! Every entry a run produces (the agent's output lines, its prompt, chro's
//! own notes) goes through one writer task, which appends it to the run's
//! JSONL file in arrival order and then delivers it to the run's live
//! [`MsgStore`]. The durable log is therefore complete by construction: no
//! subscriber can fall behind and lose an entry before it is written. The
//! live store is fan-out only; normalized conversation patches the agent's
//! normalizer pushes there are rebuilt from the raw lines on replay and are
//! not written.

use std::{path::Path, sync::Arc};

use events::MsgStore;
use log_types::LogEntry;
use tokio::{sync::mpsc, task::JoinHandle};
use tracing::{error, warn};
use uuid::Uuid;

use crate::log_writer::ExecutionLogWriter;

/// Entries waiting for the writer. A full queue makes producers (the
/// agent's output readers) wait, which slows the agent instead of losing its
/// output.
const QUEUE: usize = 1024;

/// Records entries into a live run's log; cheap to clone.
#[derive(Clone)]
pub struct RunLog {
    run_id: Uuid,
    sender: mpsc::Sender<LogEntry>,
    store: Arc<MsgStore>,
}

/// The writer task of a [`RunLog`], owned by whoever ends the run.
pub(crate) struct RunLogWriter {
    task: JoinHandle<()>,
}

/// Open the log of `run_id`, appending to its file and delivering to `store`.
pub(crate) async fn open(
    logs_dir: &Path,
    run_id: Uuid,
    store: Arc<MsgStore>,
) -> std::io::Result<(RunLog, RunLogWriter)> {
    let mut writer = ExecutionLogWriter::new(logs_dir, run_id).await?;
    let (sender, mut receiver) = mpsc::channel::<LogEntry>(QUEUE);
    let live = Arc::clone(&store);
    let task = tokio::spawn(async move {
        while let Some(entry) = receiver.recv().await {
            let finished = matches!(entry, LogEntry::Finished);
            if let Err(err) = writer.append_entry_buffered(&entry).await {
                error!(%run_id, error = %err, "failed to persist run log entry");
            }
            live.push(entry);
            // Flush once a burst is written, and always at the end.
            if finished || receiver.is_empty() {
                if let Err(err) = writer.flush().await {
                    error!(%run_id, error = %err, "failed to flush run log");
                }
            }
            if finished {
                break;
            }
        }
    });
    Ok((
        RunLog {
            run_id,
            sender,
            store,
        },
        RunLogWriter { task },
    ))
}

impl RunLog {
    /// Persist `entry`, then deliver it live. Waits while the writer is
    /// behind; never drops an entry of a running run.
    pub async fn record(&self, entry: LogEntry) {
        if self.sender.send(entry).await.is_err() {
            warn!(run_id = %self.run_id, "log entry arrived after the run's log was closed");
        }
    }

    /// The run's live store, for its normalizer and other live readers.
    pub fn store(&self) -> &Arc<MsgStore> {
        &self.store
    }
}

impl RunLogWriter {
    /// Record the end of the run and wait until every entry is written and
    /// delivered.
    pub(crate) async fn finish(self, log: &RunLog) {
        log.record(LogEntry::Finished).await;
        if let Err(err) = self.task.await {
            error!(run_id = %log.run_id, error = %err, "run log writer failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_writer::read_log_entries;

    /// More output than the live store's channel holds, recorded faster than
    /// anyone reads it: the file still holds every line, in order.
    #[tokio::test]
    async fn every_entry_reaches_the_file_in_order_however_fast_it_arrives() {
        let dir = tempfile::tempdir().unwrap();
        let run_id = Uuid::new_v4();
        let store = Arc::new(MsgStore::new());
        let (log, writer) = open(dir.path(), run_id, Arc::clone(&store)).await.unwrap();
        let lines: Vec<LogEntry> = (0..5_000)
            .map(|n| LogEntry::Stdout(format!("line {n}")))
            .collect();
        for line in &lines {
            log.record(line.clone()).await;
        }
        writer.finish(&log).await;

        let persisted = read_log_entries(dir.path(), run_id).await.unwrap();
        let mut expected = lines.clone();
        expected.push(LogEntry::Finished);
        assert_eq!(persisted, expected);
        assert_eq!(store.history(), expected);
    }

    /// Normalized patches pushed to the store stay live-only; the raw lines
    /// are what the file keeps.
    #[tokio::test]
    async fn the_file_keeps_raw_entries_and_the_store_gets_everything() {
        let dir = tempfile::tempdir().unwrap();
        let run_id = Uuid::new_v4();
        let store = Arc::new(MsgStore::new());
        let (log, writer) = open(dir.path(), run_id, Arc::clone(&store)).await.unwrap();
        let patch = LogEntry::JsonPatch(serde_json::json!([
            { "op": "add", "path": "/entries/0", "value": { "content": "x" } }
        ]));
        log.record(LogEntry::UserPrompt("hi".into())).await;
        log.record(patch.clone()).await;
        writer.finish(&log).await;

        assert_eq!(
            read_log_entries(dir.path(), run_id).await.unwrap(),
            vec![LogEntry::UserPrompt("hi".into()), LogEntry::Finished]
        );
        assert_eq!(
            store.history(),
            vec![LogEntry::UserPrompt("hi".into()), patch, LogEntry::Finished]
        );
    }
}
