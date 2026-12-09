use super::backend::Backend;
use super::{rt, SharedApiState};
use crate::directory_tree::DirectoryIndex;
use backend_protocol::{ProjectId, TreeResponse};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// One project's tree as the map reads it, indexed on the services thread.
pub struct ProjectListing {
    pub index: DirectoryIndex,
    pub overflowed: bool,
}
impl From<&TreeResponse> for ProjectListing {
    fn from(tree: &TreeResponse) -> Self {
        Self {
            index: DirectoryIndex::new(
                tree.entries
                    .iter()
                    .map(|entry| (entry.path.as_str(), entry.is_file)),
            ),
            overflowed: tree.overflowed,
        }
    }
}

#[derive(Clone, Default)]
pub struct DirectorySnapshot {
    pub revision: u64,
    pub trees: HashMap<ProjectId, Arc<ProjectListing>>,
}
#[derive(Default)]
pub(super) struct DirectoryRuntimeState {
    visible: HashSet<ProjectId>,
    snapshot: DirectorySnapshot,
    /// Wakes the driver when the visible set changes.
    changed: Arc<rt::sync::Notify>,
}
impl SharedApiState {
    pub fn sync_directories(&self, visible: HashSet<ProjectId>) {
        let mut inner = self.inner.lock().unwrap();
        let state = &mut inner.directories;
        if state.visible != visible {
            state.visible = visible;
            state.changed.notify_one();
        }
    }
    pub fn directory_snapshot(&self) -> DirectorySnapshot {
        self.inner.lock().unwrap().directories.snapshot.clone()
    }
    fn publish_tree(&self, project: ProjectId, listing: ProjectListing) {
        let mut inner = self.inner.lock().unwrap();
        let state = &mut inner.directories;
        if !state.visible.contains(&project) {
            return;
        }
        state.snapshot.trees.insert(project, Arc::new(listing));
        state.snapshot.revision = state.snapshot.revision.wrapping_add(1);
        self.bump_ui_revision(&mut inner);
    }
}

/// Follows the tree of every project whose map is on screen. A change
/// notification that leaves the listing as it was publishes nothing, so file
/// activity elsewhere in the project does not rebuild the sidebar.
pub(super) async fn drive(client: Backend, api: SharedApiState) {
    let mut followers: HashMap<ProjectId, rt::JoinHandle<()>> = HashMap::new();
    let changed = api.inner.lock().unwrap().directories.changed.clone();
    loop {
        let visible = api.inner.lock().unwrap().directories.visible.clone();
        followers.retain(|id, handle| {
            if visible.contains(id) {
                true
            } else {
                handle.abort();
                false
            }
        });
        for id in visible {
            followers.entry(id).or_insert_with(|| {
                let client = client.clone();
                let api = api.clone();
                rt::spawn(async move {
                    // The stream reports the current state on connect, so the
                    // first notification is the initial load.
                    let mut events = client.subscribe_project_tree(id);
                    let mut published: Option<TreeResponse> = None;
                    while events.recv().await.is_some() {
                        let Ok(tree) = client.project_tree(id).await else {
                            continue;
                        };
                        if published.as_ref() != Some(&tree) {
                            api.publish_tree(id, ProjectListing::from(&tree));
                            published = Some(tree);
                        }
                    }
                })
            });
        }
        changed.notified().await;
    }
}
