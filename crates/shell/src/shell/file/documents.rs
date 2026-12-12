//! The files the window shows as the disk holds them: the documents it has
//! open, as the services read them and as this window wrote them since, and
//! what the backend knows about the local images its conversations show.
//! The store is an entity: every change is published as a
//! [`DocumentChanges`], which the views that show files subscribe to. The
//! text being edited lives in each document's session; this is the disk side
//! it is compared with.

use std::collections::{HashMap, HashSet};

use gpui::Context;

use crate::files_state::{FileDocumentState, FileResourceKey};
use crate::services::{apply_map_delta, ImageMetadataState, MapDelta};

#[derive(Default)]
pub(in crate::shell) struct DocumentStore {
    documents: HashMap<FileResourceKey, FileDocumentState>,
    images: HashMap<String, ImageMetadataState>,
}

/// The documents and images a change touched.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::shell) struct DocumentChanges {
    pub(in crate::shell) resources: HashSet<FileResourceKey>,
    pub(in crate::shell) images: HashSet<String>,
}

impl DocumentChanges {
    pub(in crate::shell) fn any(&self) -> bool {
        !self.resources.is_empty() || !self.images.is_empty()
    }
}

impl gpui::EventEmitter<DocumentChanges> for DocumentStore {}

impl DocumentStore {
    pub(in crate::shell) fn get(&self, resource: &FileResourceKey) -> Option<&FileDocumentState> {
        self.documents.get(resource)
    }

    pub(in crate::shell) fn contains(&self, resource: &FileResourceKey) -> bool {
        self.documents.contains_key(resource)
    }

    pub(in crate::shell) fn documents(&self) -> &HashMap<FileResourceKey, FileDocumentState> {
        &self.documents
    }

    /// What the backend knows about each local image the window asked for.
    pub(in crate::shell) fn images(&self) -> &HashMap<String, ImageMetadataState> {
        &self.images
    }

    /// Takes the documents a feed read and the image answers that changed,
    /// publishes them, and returns them.
    pub(in crate::shell) fn apply_feed(
        &mut self,
        read: HashMap<FileResourceKey, FileDocumentState>,
        images: MapDelta<String, ImageMetadataState>,
        cx: &mut Context<Self>,
    ) -> DocumentChanges {
        let mut changes = DocumentChanges {
            images: apply_map_delta(&mut self.images, images),
            ..DocumentChanges::default()
        };
        for (resource, state) in read {
            if self.documents.get(&resource) != Some(&state) {
                changes.resources.insert(resource.clone());
                self.documents.insert(resource, state);
            }
        }
        self.publish(changes.clone(), cx);
        changes
    }

    /// This window wrote `content` to `resource`, which the disk now holds
    /// at `revision`.
    pub(in crate::shell) fn record_written(
        &mut self,
        resource: &FileResourceKey,
        content: &str,
        revision: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(FileDocumentState::Ready(file)) = self.documents.get_mut(resource) else {
            return;
        };
        if file.content == content && file.revision == revision {
            return;
        }
        file.content = content.to_owned();
        file.size = content.len() as u64;
        file.revision = revision;
        self.publish(
            DocumentChanges {
                resources: HashSet::from([resource.clone()]),
                ..DocumentChanges::default()
            },
            cx,
        );
    }

    /// Forgets the documents `keep` rejects: closed, deleted or moved files.
    pub(in crate::shell) fn retain(
        &mut self,
        mut keep: impl FnMut(&FileResourceKey) -> bool,
        cx: &mut Context<Self>,
    ) {
        let mut changes = DocumentChanges::default();
        self.documents.retain(|resource, _| {
            let kept = keep(resource);
            if !kept {
                changes.resources.insert(resource.clone());
            }
            kept
        });
        self.publish(changes, cx);
    }

    fn publish(&mut self, changes: DocumentChanges, cx: &mut Context<Self>) {
        if changes.any() {
            cx.emit(changes);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use backend_protocol::{ProjectId, WorkspaceScope};
    use gpui::AppContext as _;
    use uuid::Uuid;

    use super::*;

    fn resource(path: &str) -> FileResourceKey {
        FileResourceKey::new(
            WorkspaceScope::Project(ProjectId::from_uuid(Uuid::from_u128(1))),
            path,
        )
        .expect("a workspace path")
    }

    fn ready(content: &str, revision: &str) -> FileDocumentState {
        FileDocumentState::Ready(
            serde_json::from_value(serde_json::json!({
                "relative_path": "notes.md",
                "content": content,
                "size": content.len(),
                "truncated": false,
                "modified_at": null,
                "revision": revision,
            }))
            .expect("a project file"),
        )
    }

    #[gpui::test]
    fn the_store_publishes_exactly_the_documents_that_changed(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| DocumentStore::default());
        let published = Rc::new(RefCell::new(Vec::new()));
        let seen = published.clone();
        cx.update(|cx| {
            cx.subscribe(&store, move |_, changes: &DocumentChanges, _| {
                seen.borrow_mut().push(changes.clone());
            })
            .detach();
        });
        let (notes, todo) = (resource("notes.md"), resource("todo.md"));
        let read = HashMap::from([
            (notes.clone(), ready("v1", "disk-1")),
            (todo.clone(), FileDocumentState::Loading),
        ]);
        let image = "/tmp/picture.png".to_owned();
        let answer = HashMap::from([(image.clone(), Some(ImageMetadataState::Loading))]);
        let changes = store.update(cx, |store, cx| store.apply_feed(read.clone(), answer, cx));
        assert_eq!(
            changes.resources,
            HashSet::from([notes.clone(), todo.clone()])
        );
        assert_eq!(changes.images, HashSet::from([image]));

        // The same read again changes nothing.
        let changes = store.update(cx, |store, cx| store.apply_feed(read, HashMap::new(), cx));
        assert!(!changes.any());
        assert_eq!(published.borrow().len(), 1);

        // A write lands on the disk side of the document.
        store.update(cx, |store, cx| {
            store.record_written(&notes, "v2", Some("disk-2".into()), cx)
        });
        store.read_with(cx, |store, _| {
            assert_eq!(store.get(&notes), Some(&ready("v2", "disk-2")));
        });
        assert_eq!(
            published.borrow().last(),
            Some(&DocumentChanges {
                resources: HashSet::from([notes.clone()]),
                images: HashSet::new(),
            })
        );

        // Nothing to write to a document that is not read yet.
        store.update(cx, |store, cx| store.record_written(&todo, "x", None, cx));
        assert_eq!(published.borrow().len(), 2);

        store.update(cx, |store, cx| {
            store.retain(|resource| *resource != todo, cx)
        });
        store.read_with(cx, |store, _| {
            assert!(store.get(&todo).is_none());
            assert!(store.get(&notes).is_some());
        });
        assert_eq!(published.borrow().len(), 3);
    }
}
