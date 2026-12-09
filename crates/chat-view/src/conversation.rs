//! Task-scoped conversation state shared by the desktop shell and chat views.

use std::collections::HashMap;
use std::sync::Arc;

use backend_protocol::{DisplayEntry, TaskId};

/// Owns task-scoped transcript data independently from any workspace tab or
/// host shell. The stream state stays generic so hosts can retain their own
/// transport/error vocabulary without coupling this leaf crate back to them.
pub struct ConversationModel<StreamState> {
    entries: HashMap<TaskId, Arc<Vec<DisplayEntry>>>,
    empty: Arc<Vec<DisplayEntry>>,
    streams: HashMap<TaskId, StreamState>,
}

impl<StreamState> Default for ConversationModel<StreamState> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            empty: Arc::default(),
            streams: HashMap::new(),
        }
    }
}

impl<StreamState> ConversationModel<StreamState> {
    /// Dirty task payloads merge into the cache, while stream states replace
    /// their complete snapshot. A payload is kept as sent, never copied.
    pub fn apply_feed(
        &mut self,
        entries: HashMap<TaskId, Arc<Vec<DisplayEntry>>>,
        streams: HashMap<TaskId, StreamState>,
    ) {
        self.entries.extend(entries);
        self.streams = streams;
    }

    pub fn entries(&self, task_id: TaskId) -> &[DisplayEntry] {
        self.entries
            .get(&task_id)
            .map(|entries| entries.as_slice())
            .unwrap_or_default()
    }

    /// An immutable snapshot retains identity across unrelated feeds and UI
    /// frames. Replacing a dirty task never mutates an existing snapshot.
    /// A surface whose task is still being created (`None`) reads the shared
    /// empty transcript, so its optimistic prompt projects with stable identity.
    pub fn snapshot(&self, task_id: Option<TaskId>) -> Arc<Vec<DisplayEntry>> {
        task_id
            .and_then(|task_id| self.entries.get(&task_id))
            .unwrap_or(&self.empty)
            .clone()
    }

    pub fn all_entries(&self) -> impl Iterator<Item = &DisplayEntry> {
        self.entries.values().flat_map(|entries| entries.iter())
    }

    pub fn stream(&self, task_id: TaskId) -> Option<&StreamState> {
        self.streams.get(&task_id)
    }

    pub fn counts(&self) -> (usize, usize) {
        (self.entries.len(), self.streams.len())
    }
}

/// Adds an optimistic message without copying the transcript on each frame.
/// Source identity and the complete pending entry are both invalidation keys;
/// this includes unknown wire fields, not only the visible text or entry key.
#[derive(Default)]
pub struct ConversationProjection {
    source: Option<Arc<Vec<DisplayEntry>>>,
    pending: Option<DisplayEntry>,
    entries: Arc<Vec<DisplayEntry>>,
}

impl ConversationProjection {
    pub fn project(
        &mut self,
        source: Arc<Vec<DisplayEntry>>,
        pending: Option<DisplayEntry>,
    ) -> Arc<Vec<DisplayEntry>> {
        if self
            .source
            .as_ref()
            .is_some_and(|previous| Arc::ptr_eq(previous, &source))
            && self.pending == pending
        {
            return self.entries.clone();
        }
        self.entries = if let Some(pending) = &pending {
            let mut entries = source.as_ref().clone();
            entries.push(pending.clone());
            Arc::new(entries)
        } else {
            source.clone()
        };
        self.source = Some(source);
        self.pending = pending;
        self.entries.clone()
    }
}
