//! Open documents and how their edits reach the disk.
//!
//! A [`DocumentSession`] holds one document's text and its saving: the buffer
//! the views edit, the disk revision the next write expects, the revision a
//! save was asked for and the write in flight. The window's views share it
//! while they show the document; its writer holds it until every save asked
//! of it has landed, so neither a closed tab nor a closed window cuts a save
//! short.
//!
//! The writer runs on the drivers' runtime but outside the window's scope.
//! When a write lands and a newer save was asked for meanwhile, the writer
//! issues the next write itself; nothing waits for the window to apply the
//! result first.

use std::sync::{Arc, Mutex, MutexGuard};

use editor_view::{TextBuffer, AUTOSAVE_DELAY_MS};

use super::backend::Backend;
use super::{rt, SharedApiState};
use crate::files_state::FileResourceKey;

/// One open document of a window. Clones share it.
#[derive(Clone)]
pub struct DocumentSession(Arc<SessionInner>);

struct SessionInner {
    resource: FileResourceKey,
    state: Mutex<DocumentState>,
}

/// A document's text and where its saving stands.
pub struct DocumentState {
    /// The text the views edit.
    pub buffer: TextBuffer,
    /// The disk revision the document was last read or written at. The next
    /// write expects the file to still be at it.
    pub disk_revision: Option<String>,
    /// When the first unsaved edit armed a save.
    save_due_ms: Option<u64>,
    /// The newest buffer revision a save was asked for.
    requested: Option<u64>,
    /// The buffer revision being written.
    writing: Option<u64>,
    /// A writer holds the document: it writes until no asked-for save is left.
    writer_active: bool,
    last_error: Option<String>,
}

/// One write: the buffer at `revision`, expecting the disk at `expected`.
pub(super) struct DocumentWrite {
    pub(super) revision: u64,
    pub(super) content: String,
    pub(super) expected: Option<String>,
}

/// A landed or failed write, for the window to show.
#[derive(Clone, Debug)]
pub struct DocumentWriteResult {
    pub resource: FileResourceKey,
    /// The buffer revision written.
    pub revision: u64,
    /// The text written.
    pub content: String,
    /// The disk revision the write left, or why it failed.
    pub result: Result<Option<String>, String>,
}

impl DocumentSession {
    /// A document read from disk as `content` at `disk_revision`.
    pub fn new(resource: FileResourceKey, content: &str, disk_revision: Option<String>) -> Self {
        Self(Arc::new(SessionInner {
            resource,
            state: Mutex::new(DocumentState {
                buffer: TextBuffer::new(content, disk_revision.clone()),
                disk_revision,
                save_due_ms: None,
                requested: None,
                writing: None,
                writer_active: false,
                last_error: None,
            }),
        }))
    }

    pub fn resource(&self) -> &FileResourceKey {
        &self.0.resource
    }

    /// The document's state. Documents live on the window's thread; a second
    /// lock while one is held there is a bug, reported at once rather than
    /// left to hang the window.
    pub fn lock(&self) -> MutexGuard<'_, DocumentState> {
        self.0
            .state
            .try_lock()
            .expect("a document is locked once at a time on the window's thread")
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl DocumentState {
    /// Records an edit. Returns the deadline when this edit armed the save,
    /// so the window sets one timer per armed save; later edits do not push
    /// it back, so continuous typing still saves regularly.
    pub fn on_edit(&mut self, now_ms: u64) -> Option<u64> {
        if self.save_due_ms.is_some() {
            return None;
        }
        let due = now_ms.saturating_add(AUTOSAVE_DELAY_MS);
        self.save_due_ms = Some(due);
        Some(due)
    }

    /// Whether the armed save is due at `now_ms`.
    pub fn save_due(&self, now_ms: u64) -> bool {
        self.save_due_ms.is_some_and(|due| now_ms >= due)
    }

    /// Asks for the current text to be saved. False when nothing is unsaved.
    pub(super) fn request_save(&mut self) -> bool {
        self.save_due_ms = None;
        if !self.buffer.is_dirty() {
            return false;
        }
        self.requested = Some(self.buffer.revision());
        true
    }

    /// The newest revision a save was asked for and not yet written.
    pub(super) fn requested(&self) -> Option<u64> {
        self.requested
    }

    /// A write is on its way to the disk.
    pub fn is_writing(&self) -> bool {
        self.writing.is_some()
    }

    /// Edits are not on disk yet, or a writer still holds the document.
    pub fn has_unsaved_work(&self) -> bool {
        self.buffer.is_dirty() || self.writer_active
    }

    /// Why the last write failed, until a write lands.
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Claims the document for a writer. False when one already holds it.
    pub(super) fn begin_writer(&mut self) -> bool {
        !std::mem::replace(&mut self.writer_active, true)
    }

    /// The next write the asked-for saves need, or `None` (releasing the
    /// writer) once they have landed. A write takes the newest text.
    pub(super) fn next_write(&mut self) -> Option<DocumentWrite> {
        let pending = self
            .requested
            .is_some_and(|revision| revision > self.buffer.saved_revision());
        if !pending || !self.buffer.is_dirty() {
            self.requested = None;
            self.writer_active = false;
            return None;
        }
        let revision = self.buffer.revision();
        self.writing = Some(revision);
        Some(DocumentWrite {
            revision,
            content: self.buffer.content(),
            expected: self.disk_revision.clone(),
        })
    }

    /// Records how `write` ended. A failed write releases the writer and
    /// leaves the text unsaved; the next save asked for tries again.
    pub(super) fn finish_write(
        &mut self,
        write: &DocumentWrite,
        result: &Result<Option<String>, String>,
    ) {
        self.writing = None;
        match result {
            Ok(disk_revision) => {
                self.buffer
                    .mark_saved(write.revision, &write.content, disk_revision.clone());
                self.disk_revision.clone_from(disk_revision);
                self.last_error = None;
            }
            Err(error) => {
                self.last_error = Some(error.clone());
                self.requested = None;
                self.writer_active = false;
            }
        }
    }
}

/// Starts a writer for each document a save was asked for that no writer
/// holds yet. Writers are detached from the window's scope: stopping the
/// window's drivers does not stop a write, or the write that follows it.
pub(super) fn start_writers(client: &Backend, api: &SharedApiState) {
    for document in api.drain_document_saves() {
        if document.lock().begin_writer() {
            rt::spawn_detached(write(client.clone(), api.clone(), document));
        }
    }
}

/// Writes `document` until every save asked of it has landed or a write
/// fails.
async fn write(client: Backend, api: SharedApiState, document: DocumentSession) {
    loop {
        let Some(write) = document.lock().next_write() else {
            break;
        };
        // A read already on its way predates this write and must not come
        // back as an external change.
        api.discard_file_document_reads(document.resource());
        let result = write_text(&client, document.resource(), &write).await;
        document.lock().finish_write(&write, &result);
        let failed = result.is_err();
        api.publish_document_write(DocumentWriteResult {
            resource: document.resource().clone(),
            revision: write.revision,
            content: write.content,
            result,
        });
        if failed {
            break;
        }
    }
    api.document_writer_stopped(&document);
}

async fn write_text(
    client: &Backend,
    resource: &FileResourceKey,
    write: &DocumentWrite,
) -> Result<Option<String>, String> {
    let mut request = backend_protocol::WriteProjectFileRequest {
        relative_path: resource.relative_path.clone(),
        content: write.content.clone(),
        expected_revision: write.expected.clone(),
    };
    let file = if let Some(root) = &resource.workspace_root {
        request.relative_path = std::path::Path::new(&resource.relative_path)
            .strip_prefix(root)
            .map_err(|error| error.to_string())?
            .to_string_lossy()
            .into_owned();
        client.write_attached_workspace_file(root, &request).await
    } else {
        client.write_workspace_file(resource.scope, &request).await
    };
    file.map(|file| file.file.revision.or(file.file.modified_at))
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use backend_protocol::{ProjectId, WorkspaceScope};
    use uuid::Uuid;

    fn document(content: &str) -> DocumentSession {
        let resource = FileResourceKey::new(
            WorkspaceScope::Project(ProjectId::from_uuid(Uuid::from_u128(5))),
            "notes.md",
        )
        .unwrap();
        DocumentSession::new(resource, content, Some("disk-0".into()))
    }

    #[test]
    fn a_save_asked_for_during_a_write_follows_it_with_the_newest_text() {
        let document = document("v0");
        let mut state = document.lock();
        state.buffer.replace_all("A");
        assert!(state.request_save());
        assert!(state.begin_writer());
        let first = state.next_write().expect("A is written");
        assert_eq!(
            (first.content.as_str(), first.expected.as_deref()),
            ("A", Some("disk-0"))
        );
        assert!(state.is_writing());

        state.buffer.replace_all("AB");
        assert!(state.request_save());
        assert!(!state.begin_writer(), "the running writer takes the save");
        state.finish_write(&first, &Ok(Some("disk-1".into())));
        let second = state.next_write().expect("the follow-up is written");
        assert_eq!(
            (second.content.as_str(), second.expected.as_deref()),
            ("AB", Some("disk-1"))
        );
        state.finish_write(&second, &Ok(Some("disk-2".into())));
        assert!(state.next_write().is_none());
        assert!(!state.has_unsaved_work());
        assert_eq!(state.disk_revision.as_deref(), Some("disk-2"));
    }

    #[test]
    fn a_failed_write_keeps_the_text_unsaved_until_the_next_save() {
        let document = document("v0");
        let mut state = document.lock();
        state.buffer.replace_all("A");
        assert!(state.request_save());
        assert!(state.begin_writer());
        let write = state.next_write().unwrap();
        state.finish_write(&write, &Err("disk full".into()));
        assert_eq!(state.last_error(), Some("disk full"));
        assert!(state.buffer.is_dirty());
        assert!(state.has_unsaved_work());
        assert!(state.begin_writer(), "the failure released the writer");
        assert!(state.next_write().is_none(), "nothing is retried unasked");

        assert!(state.request_save());
        assert!(state.begin_writer());
        let retry = state.next_write().expect("the next save retries");
        state.finish_write(&retry, &Ok(Some("disk-1".into())));
        assert_eq!(state.last_error(), None);
    }

    #[test]
    fn a_clean_document_asks_for_no_write_and_its_edit_arms_one_save() {
        let document = document("v0");
        let mut state = document.lock();
        assert!(!state.request_save());
        state.buffer.replace_all("A");
        assert_eq!(state.on_edit(1_000), Some(1_000 + AUTOSAVE_DELAY_MS));
        assert_eq!(state.on_edit(1_500), None, "later edits keep the deadline");
        assert!(!state.save_due(1_000 + AUTOSAVE_DELAY_MS - 1));
        assert!(state.save_due(1_000 + AUTOSAVE_DELAY_MS));
        assert!(state.request_save());
        assert!(!state.save_due(u64::MAX), "asking for the save disarms it");
    }
}
