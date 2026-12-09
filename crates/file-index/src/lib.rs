//! File indexer + worktree watchers.
//!
//! Reproduces the reconstructed watcher design: `attach` is lightweight and
//! reference-counted (a recursive watcher is shared by fingerprint and dropped
//! only when the last consumer detaches), while real indexing happens off the
//! critical path. The actual index store is left to the consumer via a callback
//! so this crate depends on no persistence layer.

pub mod watcher;

pub use watcher::{FileIndexEvent, IndexCallback, WatchError, WorktreeWatchers};

use std::path::PathBuf;

/// The set of roots the indexer is responsible for. Driven by the active
/// project/worktree selection.
#[derive(Debug, Clone, Default)]
pub struct FileIndexSelection {
    pub roots: Vec<PathBuf>,
}

impl FileIndexSelection {
    pub fn single(root: impl Into<PathBuf>) -> Self {
        Self {
            roots: vec![root.into()],
        }
    }
}

/// Coordinates watcher attachment for the current selection. Indexing of the
/// observed changes is delegated to the callback supplied at construction.
pub struct FileIndexer {
    watchers: WorktreeWatchers,
    selection: FileIndexSelection,
}

impl FileIndexer {
    pub fn new(on_event: IndexCallback) -> Self {
        Self {
            watchers: WorktreeWatchers::new(on_event),
            selection: FileIndexSelection::default(),
        }
    }

    /// Attach watchers for `selection`, reusing any already-watched roots and
    /// dropping ones no longer selected. Cheap: it only diffs fingerprints.
    pub fn attach(&mut self, selection: FileIndexSelection) -> Result<(), WatchError> {
        for root in &selection.roots {
            self.watchers.attach(root.clone())?;
        }
        let dropped: Vec<PathBuf> = self
            .selection
            .roots
            .iter()
            .filter(|r| !selection.roots.contains(r))
            .cloned()
            .collect();
        for root in dropped {
            self.watchers.detach(&root);
        }
        self.selection = selection;
        Ok(())
    }

    pub fn selection(&self) -> &FileIndexSelection {
        &self.selection
    }
}
