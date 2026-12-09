//! Bridges the workspace's project selection to the file-index watchers. Attach
//! is lightweight (the design's contract); indexing happens in the background.

use std::sync::Arc;

use file_index::{FileIndexSelection, FileIndexer};
use workspace::WorkspaceState;

/// Build a file-index selection from the workspace's active project.
pub fn selection_for(state: &WorkspaceState) -> FileIndexSelection {
    match state.active_project() {
        Some(project) => FileIndexSelection::single(project.root.clone()),
        None => FileIndexSelection::default(),
    }
}

/// Create an indexer that logs observed changes, then attach the selection.
pub fn attach(state: &WorkspaceState) -> FileIndexer {
    let mut indexer = FileIndexer::new(Arc::new(|event| {
        tracing::trace!(target: "watcher", path = %event.path.display(), "fs change");
    }));
    if let Err(err) = indexer.attach(selection_for(state)) {
        tracing::warn!(target: "watcher", %err, "file index attach failed");
    }
    indexer
}
