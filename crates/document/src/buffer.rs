//! Editable text, reconciliation and save scheduling, independent of the UI.
use crate::merge_text_changes;
use ropey::Rope;
use std::ops::Range;
use thiserror::Error;

/// Delay between the first unsaved edit and the automatic save.
pub const AUTOSAVE_DELAY_MS: u64 = 2_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextSelection {
    pub anchor: usize,
    pub head: usize,
}

impl TextSelection {
    pub fn range(self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
}

#[derive(Clone, Debug)]
struct BufferSnapshot {
    text: Rope,
    selection: TextSelection,
}

/// What a disk read did to an open document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalChange {
    /// The text on screen did not change.
    Unchanged,
    /// The document had no unsaved edits and now shows the disk text.
    Replaced,
    /// Unsaved edits were replayed onto the disk text and still need saving.
    Merged,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum BufferError {
    #[error("edit range {start}..{end} is outside the {len}-character document")]
    RangeOutOfBounds {
        start: usize,
        end: usize,
        len: usize,
    },
}

/// Source-of-truth editable document. Rope indices are Unicode scalar indices,
/// keeping native selection and mutation independent from UTF-8 byte width.
#[derive(Clone, Debug)]
pub struct TextBuffer {
    text: Rope,
    saved_text: Rope,
    revision: u64,
    saved_revision: u64,
    selection: TextSelection,
    undo: Vec<BufferSnapshot>,
    redo: Vec<BufferSnapshot>,
    external_revision: Option<String>,
}

impl TextBuffer {
    pub fn new(content: &str, external_revision: Option<String>) -> Self {
        let text = Rope::from_str(content);
        Self {
            saved_text: text.clone(),
            text,
            revision: 0,
            saved_revision: 0,
            selection: TextSelection::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            external_revision,
        }
    }

    pub fn content(&self) -> String {
        self.text.to_string()
    }

    pub fn len_chars(&self) -> usize {
        self.text.len_chars()
    }

    pub const fn revision(&self) -> u64 {
        self.revision
    }

    pub const fn saved_revision(&self) -> u64 {
        self.saved_revision
    }

    pub fn is_dirty(&self) -> bool {
        self.text != self.saved_text
    }

    pub const fn selection(&self) -> TextSelection {
        self.selection
    }

    pub fn set_selection(&mut self, selection: TextSelection) -> Result<(), BufferError> {
        let len = self.len_chars();
        if selection.anchor > len || selection.head > len {
            return Err(BufferError::RangeOutOfBounds {
                start: selection.anchor,
                end: selection.head,
                len,
            });
        }
        self.selection = selection;
        Ok(())
    }

    pub fn replace_chars(
        &mut self,
        range: Range<usize>,
        replacement: &str,
    ) -> Result<(), BufferError> {
        let len = self.len_chars();
        if range.start > range.end || range.end > len {
            return Err(BufferError::RangeOutOfBounds {
                start: range.start,
                end: range.end,
                len,
            });
        }
        self.push_undo_snapshot();
        self.text.remove(range.clone());
        self.text.insert(range.start, replacement);
        let caret = range.start + replacement.chars().count();
        self.selection = TextSelection {
            anchor: caret,
            head: caret,
        };
        self.revision = self.revision.wrapping_add(1);
        self.redo.clear();
        Ok(())
    }

    pub fn replace_all(&mut self, content: &str) {
        if self.text == Rope::from_str(content) {
            return;
        }
        self.push_undo_snapshot();
        self.text = Rope::from_str(content);
        let caret = self.text.len_chars();
        self.selection = TextSelection {
            anchor: caret,
            head: caret,
        };
        self.revision = self.revision.wrapping_add(1);
        self.redo.clear();
    }

    /// Update durability state from an editor that owns its own undo history.
    /// The native engine already determined that the document changed. Adopt
    /// its persistent rope without rebuilding text or duplicating undo history.
    pub fn adopt_native_snapshot(&mut self, snapshot: Rope) {
        self.text = snapshot;
        self.revision = self.revision.wrapping_add(1);
        self.undo.clear();
        self.redo.clear();
        let len = self.text.len_chars();
        self.selection.anchor = self.selection.anchor.min(len);
        self.selection.head = self.selection.head.min(len);
    }

    pub fn adopt_native_text(&mut self, content: &str) {
        let next = Rope::from_str(content);
        if self.text == next {
            return;
        }
        self.text = next;
        self.revision = self.revision.wrapping_add(1);
        self.undo.clear();
        self.redo.clear();
        let len = self.text.len_chars();
        self.selection.anchor = self.selection.anchor.min(len);
        self.selection.head = self.selection.head.min(len);
    }

    pub fn undo(&mut self) -> bool {
        let Some(snapshot) = self.undo.pop() else {
            return false;
        };
        self.redo.push(BufferSnapshot {
            text: self.text.clone(),
            selection: self.selection,
        });
        self.text = snapshot.text;
        self.selection = snapshot.selection;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(snapshot) = self.redo.pop() else {
            return false;
        };
        self.undo.push(BufferSnapshot {
            text: self.text.clone(),
            selection: self.selection,
        });
        self.text = snapshot.text;
        self.selection = snapshot.selection;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub fn mark_saved(&mut self, revision: u64, content: &str, external_revision: Option<String>) {
        self.saved_revision = self.saved_revision.max(revision.min(self.revision));
        self.saved_text = Rope::from_str(content);
        self.external_revision = external_revision;
    }

    /// Reconciles the document with freshly read disk text: a read matching
    /// what was last saved changes nothing, clean text is replaced, and unsaved
    /// edits are merged so an external change never overwrites them.
    pub fn apply_external_change(
        &mut self,
        content: &str,
        external_revision: Option<String>,
    ) -> ExternalChange {
        self.external_revision = external_revision;
        let disk = Rope::from_str(content);
        if disk == self.saved_text {
            return ExternalChange::Unchanged;
        }
        let base = std::mem::replace(&mut self.saved_text, disk);
        if self.text == self.saved_text {
            self.saved_revision = self.revision;
            return ExternalChange::Unchanged;
        }
        self.revision = self.revision.wrapping_add(1);
        let change = if self.text == base {
            self.text = self.saved_text.clone();
            self.saved_revision = self.revision;
            self.undo.clear();
            self.redo.clear();
            ExternalChange::Replaced
        } else {
            self.push_undo_snapshot();
            self.text = Rope::from_str(&merge_text_changes(
                &base.to_string(),
                &self.text.to_string(),
                content,
            ));
            self.redo.clear();
            ExternalChange::Merged
        };
        let len = self.len_chars();
        self.selection = TextSelection {
            anchor: self.selection.anchor.min(len),
            head: self.selection.head.min(len),
        };
        change
    }

    fn push_undo_snapshot(&mut self) {
        self.undo.push(BufferSnapshot {
            text: self.text.clone(),
            selection: self.selection,
        });
        if self.undo.len() > 256 {
            self.undo.remove(0);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveRequest {
    pub revision: u64,
    pub content: String,
}

/// Save scheduling for one open document.
///
/// - The first unsaved edit schedules a save [`AUTOSAVE_DELAY_MS`] later. Further
///   edits do not push it back, so continuous typing still saves regularly.
/// - Only one write is in flight; a save due during a write queues exactly one
///   follow-up with the latest text.
/// - A failed write leaves the text unsaved and reports the error. The next edit
///   schedules the next attempt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AutosaveCoordinator {
    save_due_ms: Option<u64>,
    in_flight: Option<SaveRequest>,
    save_again: bool,
    last_error: Option<String>,
}

impl AutosaveCoordinator {
    /// Records an edit. Returns the deadline when this edit scheduled the
    /// save, so the host arms one timer per scheduled save.
    pub fn on_edit(&mut self, now_ms: u64) -> Option<u64> {
        if self.save_due_ms.is_some() {
            return None;
        }
        let due = now_ms.saturating_add(AUTOSAVE_DELAY_MS);
        self.save_due_ms = Some(due);
        Some(due)
    }

    pub fn save_now(&mut self, buffer: &TextBuffer) -> Option<SaveRequest> {
        self.save_due_ms = None;
        if self.in_flight.is_some() {
            self.save_again = true;
            return None;
        }
        if !buffer.is_dirty() {
            return None;
        }
        let request = SaveRequest {
            revision: buffer.revision(),
            content: buffer.content(),
        };
        self.in_flight = Some(request.clone());
        Some(request)
    }

    pub fn poll(&mut self, now_ms: u64, buffer: &TextBuffer) -> Option<SaveRequest> {
        if self.save_due_ms.is_none_or(|due| now_ms < due) {
            return None;
        }
        self.save_now(buffer)
    }

    pub fn finish(
        &mut self,
        now_ms: u64,
        result: Result<Option<String>, String>,
        buffer: &mut TextBuffer,
    ) -> bool {
        let Some(request) = self.in_flight.take() else {
            return false;
        };
        match result {
            Ok(external_revision) => {
                buffer.mark_saved(request.revision, &request.content, external_revision);
                self.last_error = None;
            }
            Err(error) => self.last_error = Some(error),
        }
        if std::mem::take(&mut self.save_again) {
            self.save_due_ms = Some(now_ms);
        }
        true
    }

    pub fn in_flight(&self) -> Option<&SaveRequest> {
        self.in_flight.as_ref()
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rope_buffer_tracks_unicode_selection_undo_and_dirty() {
        let mut buffer = TextBuffer::new("a日本語z", Some("r1".into()));
        buffer.replace_chars(1..4, "B").unwrap();
        assert_eq!(buffer.content(), "aBz");
        assert!(buffer.is_dirty());
        assert!(buffer.undo());
        assert_eq!(buffer.content(), "a日本語z");
        assert!(!buffer.is_dirty(), "undoing to the saved snapshot is clean");
        assert!(buffer.redo());
        assert_eq!(buffer.content(), "aBz");
    }

    #[test]
    fn clean_text_follows_the_disk() {
        let mut buffer = TextBuffer::new("one\n", None);
        assert_eq!(
            buffer.apply_external_change("two\n", Some("r2".into())),
            ExternalChange::Replaced
        );
        assert_eq!(buffer.content(), "two\n");
        assert!(!buffer.is_dirty());
    }

    #[test]
    fn a_read_of_what_was_saved_changes_nothing() {
        let mut buffer = TextBuffer::new("a", None);
        buffer.replace_all("ab");
        buffer.mark_saved(buffer.revision(), "ab", None);
        assert_eq!(
            buffer.apply_external_change("ab", None),
            ExternalChange::Unchanged
        );
        assert_eq!(buffer.content(), "ab");
    }

    #[test]
    fn an_external_change_merges_into_unsaved_edits() {
        let mut buffer = TextBuffer::new("alpha\nbeta\ngamma\n", None);
        buffer.replace_all("alpha\nbeta\ngamma\nmine\n");
        assert_eq!(
            buffer.apply_external_change("theirs\nalpha\nbeta\ngamma\n", None),
            ExternalChange::Merged
        );
        assert_eq!(buffer.content(), "theirs\nalpha\nbeta\ngamma\nmine\n");
        assert!(buffer.is_dirty(), "the merged text still has to be written");
    }

    #[test]
    fn an_external_change_identical_to_the_unsaved_edit_counts_as_saved() {
        let mut buffer = TextBuffer::new("a", None);
        buffer.replace_all("ab");
        assert_eq!(
            buffer.apply_external_change("ab", None),
            ExternalChange::Unchanged
        );
        assert!(!buffer.is_dirty());
    }

    #[test]
    fn autosave_fires_after_the_first_edit_not_the_last() {
        let mut buffer = TextBuffer::new("a", None);
        let mut autosave = AutosaveCoordinator::default();
        buffer.replace_all("ab");
        assert_eq!(autosave.on_edit(100), Some(2_100));
        buffer.replace_all("abc");
        assert_eq!(autosave.on_edit(1_600), None, "later edits keep the timer");
        assert_eq!(autosave.poll(2_099, &buffer), None);
        assert_eq!(autosave.poll(2_100, &buffer).unwrap().content, "abc");
        autosave.finish(2_150, Ok(None), &mut buffer);
        assert!(!buffer.is_dirty());
    }

    #[test]
    fn autosave_writes_only_when_the_text_differs_from_the_saved_text() {
        let mut buffer = TextBuffer::new("a", None);
        let mut autosave = AutosaveCoordinator::default();
        buffer.replace_all("ab");
        autosave.on_edit(0);
        buffer.replace_all("a");
        assert_eq!(autosave.poll(2_000, &buffer), None);
    }

    #[test]
    fn a_save_during_a_write_queues_one_follow_up_with_the_latest_text() {
        let mut buffer = TextBuffer::new("a", None);
        let mut autosave = AutosaveCoordinator::default();
        buffer.replace_all("ab");
        assert_eq!(autosave.save_now(&buffer).unwrap().content, "ab");

        buffer.replace_all("abc");
        assert_eq!(autosave.save_now(&buffer), None);
        assert!(autosave.finish(300, Ok(None), &mut buffer));
        assert!(buffer.is_dirty());
        assert_eq!(autosave.poll(300, &buffer).unwrap().content, "abc");
        autosave.finish(400, Ok(None), &mut buffer);
        assert!(!buffer.is_dirty());
    }

    #[test]
    fn a_failed_write_stays_unsaved_until_the_next_edit_retries_it() {
        let mut buffer = TextBuffer::new("a", None);
        let mut autosave = AutosaveCoordinator::default();
        buffer.replace_all("ab");
        autosave.save_now(&buffer).unwrap();
        autosave.finish(100, Err("disk full".into()), &mut buffer);
        assert_eq!(autosave.last_error(), Some("disk full"));
        assert!(buffer.is_dirty());
        assert_eq!(autosave.poll(100_000, &buffer), None, "no silent retry");

        buffer.replace_all("abc");
        let due = autosave.on_edit(200).unwrap();
        assert_eq!(autosave.poll(due, &buffer).unwrap().content, "abc");
        autosave.finish(due, Ok(None), &mut buffer);
        assert_eq!(autosave.last_error(), None);
    }
}
