//! Reference-counted recursive watchers, shared by path fingerprint.

use std::any::Any;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use notify::{RecursiveMode, Watcher};
use notify_debouncer_full::{new_debouncer, DebounceEventResult};

/// A coalesced filesystem change under a watched root.
#[derive(Debug, Clone)]
pub struct FileIndexEvent {
    pub path: PathBuf,
}

/// Sink for change events. Shared so multiple watchers feed one indexer.
pub type IndexCallback = Arc<dyn Fn(FileIndexEvent) + Send + Sync>;

#[derive(Debug, thiserror::Error)]
pub enum WatchError {
    #[error(transparent)]
    Notify(#[from] notify::Error),
}

/// One live recursive watcher plus its consumer count. The debouncer is held as
/// an opaque value: keeping it alive keeps the OS watch registered, and dropping
/// it unregisters — we never need to name its (version-dependent) concrete type.
struct WatcherEntry {
    refs: usize,
    _debouncer: Box<dyn Any + Send>,
}

/// Recursive watchers keyed by a canonical path fingerprint, reused across
/// consumers and dropped when the last consumer detaches.
pub struct WorktreeWatchers {
    by_fingerprint: HashMap<PathBuf, WatcherEntry>,
    on_event: IndexCallback,
}

impl WorktreeWatchers {
    pub fn new(on_event: IndexCallback) -> Self {
        Self {
            by_fingerprint: HashMap::new(),
            on_event,
        }
    }

    fn fingerprint(root: &Path) -> PathBuf {
        std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
    }

    /// Attach a recursive watcher for `root`, reusing an existing one if a
    /// consumer already watches the same fingerprint.
    pub fn attach(&mut self, root: PathBuf) -> Result<(), WatchError> {
        let key = Self::fingerprint(&root);
        if let Some(entry) = self.by_fingerprint.get_mut(&key) {
            entry.refs += 1;
            return Ok(());
        }

        let callback = self.on_event.clone();
        let mut debouncer = new_debouncer(
            Duration::from_millis(400),
            None,
            move |result: DebounceEventResult| {
                if let Ok(events) = result {
                    for event in events {
                        for path in event.paths.iter() {
                            callback(FileIndexEvent { path: path.clone() });
                        }
                    }
                }
            },
        )
        .map_err(WatchError::Notify)?;

        debouncer.watcher().watch(&key, RecursiveMode::Recursive)?;

        self.by_fingerprint.insert(
            key,
            WatcherEntry {
                refs: 1,
                _debouncer: Box::new(debouncer),
            },
        );
        Ok(())
    }

    /// Drop one consumer's interest in `root`; the OS watch is released only
    /// when the count reaches zero.
    pub fn detach(&mut self, root: &Path) {
        let key = Self::fingerprint(root);
        if let Some(entry) = self.by_fingerprint.get_mut(&key) {
            entry.refs -= 1;
            if entry.refs == 0 {
                self.by_fingerprint.remove(&key);
            }
        }
    }

    pub fn active_count(&self) -> usize {
        self.by_fingerprint.len()
    }
}
