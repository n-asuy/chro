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
    /// Dirty task payloads merge into the cache, and so do the stream states
    /// that changed (`None` for a stream that ended). A payload is kept as
    /// sent, never copied.
    pub fn apply_feed(
        &mut self,
        entries: HashMap<TaskId, Arc<Vec<DisplayEntry>>>,
        streams: HashMap<TaskId, Option<StreamState>>,
    ) {
        self.entries.extend(entries);
        for (task_id, stream) in streams {
            match stream {
                Some(stream) => self.streams.insert(task_id, stream),
                None => self.streams.remove(&task_id),
            };
        }
    }

    /// Drops the transcripts of tasks the feed no longer follows.
    pub fn forget(&mut self, tasks: &[TaskId]) {
        for task in tasks {
            self.entries.remove(task);
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str) -> TaskId {
        id.parse().unwrap()
    }

    #[test]
    fn forgetting_a_task_drops_only_its_transcript() {
        let kept = task("00000000-0000-0000-0000-000000000001");
        let released = task("00000000-0000-0000-0000-000000000002");
        let mut model = ConversationModel::<()>::default();
        model.apply_feed(
            HashMap::from([(kept, Arc::default()), (released, Arc::default())]),
            HashMap::new(),
        );
        model.forget(&[released]);
        assert!(model.entries.contains_key(&kept));
        assert!(!model.entries.contains_key(&released));
    }

    #[test]
    fn a_feed_changes_only_the_streams_it_names() {
        let (first, second) = (
            task("00000000-0000-0000-0000-000000000001"),
            task("00000000-0000-0000-0000-000000000002"),
        );
        let mut model = ConversationModel::<u8>::default();
        model.apply_feed(
            HashMap::new(),
            HashMap::from([(first, Some(1)), (second, Some(2))]),
        );
        model.apply_feed(HashMap::new(), HashMap::from([(first, Some(3))]));
        assert_eq!(model.stream(first), Some(&3));
        assert_eq!(model.stream(second), Some(&2), "an unnamed stream stays");
        model.apply_feed(HashMap::new(), HashMap::from([(second, None)]));
        assert_eq!(model.stream(second), None);
    }
}
