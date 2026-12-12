//! The workspace data the services feed the window: each scope's file tree,
//! each repository's review state, project searches, folder suggestions and
//! file operation progress. The store is an entity: it applies what a feed
//! changed and publishes it as a [`WorkspaceChanges`], which the views that
//! show workspace data subscribe to.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use backend_protocol::{GitScope, ProjectId, WorkspaceScope};
use gpui::Context;
use uuid::Uuid;

use crate::files_state::{ProjectSearchState, WorkspaceTreeState};
use crate::review_state::{RepositoryReviewState, ReviewStore};
use crate::search_suggestions::FolderSuggestions;
use crate::services::{apply_map_delta, WorkspaceFeedDelta, WorkspaceFileOperationProgress};

#[derive(Default)]
pub(in crate::shell) struct WorkspaceStore {
    trees: HashMap<WorkspaceScope, WorkspaceTreeState>,
    /// Advances for a scope each time its tree arrives; rows derived from a
    /// tree key on it.
    tree_epochs: HashMap<WorkspaceScope, u64>,
    reviews: ReviewStore,
    project_searches: HashMap<ProjectId, ProjectSearchState>,
    project_folder_suggestions: HashMap<ProjectId, FolderSuggestions>,
    file_operation_progress: HashMap<Uuid, WorkspaceFileOperationProgress>,
}

/// What a workspace feed changed in the store.
#[derive(Clone, Debug, Default)]
pub(in crate::shell) struct WorkspaceChanges {
    /// Scopes whose file tree arrived.
    pub(in crate::shell) trees: HashSet<WorkspaceScope>,
    /// Repositories whose review state changed, each with the state it
    /// replaced.
    pub(in crate::shell) reviews: Vec<(GitScope, Arc<RepositoryReviewState>)>,
    pub(in crate::shell) searches: bool,
    pub(in crate::shell) folder_suggestions: bool,
    pub(in crate::shell) file_operations: bool,
}

impl WorkspaceChanges {
    pub(in crate::shell) fn any(&self) -> bool {
        !self.trees.is_empty()
            || !self.reviews.is_empty()
            || self.searches
            || self.folder_suggestions
            || self.file_operations
    }

    /// Whether the review state of `scope` changed.
    pub(in crate::shell) fn review(&self, scope: GitScope) -> bool {
        self.reviews.iter().any(|(changed, _)| *changed == scope)
    }
}

impl gpui::EventEmitter<WorkspaceChanges> for WorkspaceStore {}

impl WorkspaceStore {
    pub(in crate::shell) fn trees(&self) -> &HashMap<WorkspaceScope, WorkspaceTreeState> {
        &self.trees
    }

    /// How many times the tree of `scope` has arrived.
    pub(in crate::shell) fn tree_epoch(&self, scope: WorkspaceScope) -> u64 {
        self.tree_epochs.get(&scope).copied().unwrap_or(0)
    }

    pub(in crate::shell) fn reviews(&self) -> &ReviewStore {
        &self.reviews
    }

    pub(in crate::shell) fn project_searches(&self) -> &HashMap<ProjectId, ProjectSearchState> {
        &self.project_searches
    }

    pub(in crate::shell) fn project_folder_suggestions(
        &self,
    ) -> &HashMap<ProjectId, FolderSuggestions> {
        &self.project_folder_suggestions
    }

    pub(in crate::shell) fn file_operation_progress(
        &self,
    ) -> &HashMap<Uuid, WorkspaceFileOperationProgress> {
        &self.file_operation_progress
    }

    /// Applies what a feed changed, publishes it, and returns it.
    pub(in crate::shell) fn apply_feed(
        &mut self,
        delta: WorkspaceFeedDelta,
        cx: &mut Context<Self>,
    ) -> WorkspaceChanges {
        let changes = self.apply_delta(delta);
        if changes.any() {
            cx.emit(changes.clone());
        }
        changes
    }

    fn apply_delta(&mut self, delta: WorkspaceFeedDelta) -> WorkspaceChanges {
        let trees = delta.trees.keys().copied().collect::<HashSet<_>>();
        for (scope, tree) in delta.trees {
            let epoch = self.tree_epochs.entry(scope).or_default();
            *epoch = epoch.wrapping_add(1);
            self.trees.insert(scope, tree);
        }
        WorkspaceChanges {
            trees,
            reviews: self.reviews.apply_changes(delta.reviews),
            searches: !apply_map_delta(&mut self.project_searches, delta.project_searches)
                .is_empty(),
            folder_suggestions: !apply_map_delta(
                &mut self.project_folder_suggestions,
                delta.project_folder_suggestions,
            )
            .is_empty(),
            file_operations: !apply_map_delta(
                &mut self.file_operation_progress,
                delta.file_operation_progress,
            )
            .is_empty(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::AppContext as _;

    use super::*;

    #[gpui::test]
    fn a_feed_publishes_what_it_changed_in_the_workspace(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| WorkspaceStore::default());
        let published = Rc::new(RefCell::new(Vec::new()));
        let seen = published.clone();
        cx.update(|cx| {
            cx.subscribe(&store, move |_, changes: &WorkspaceChanges, _| {
                seen.borrow_mut().push(changes.clone());
            })
            .detach();
        });
        let apply = |delta, cx: &mut gpui::TestAppContext| {
            store.update(cx, |store, cx| store.apply_feed(delta, cx))
        };
        assert!(!apply(WorkspaceFeedDelta::default(), cx).any());
        assert!(
            published.borrow().is_empty(),
            "an empty feed publishes nothing"
        );

        let project = ProjectId::from_uuid(Uuid::from_u128(1));
        let operation = Uuid::from_u128(2);
        let scope = GitScope::Project(project);
        let changes = apply(
            WorkspaceFeedDelta {
                reviews: HashMap::from([(scope, Arc::new(RepositoryReviewState::default()))]),
                project_searches: HashMap::from([(project, Some(ProjectSearchState::Idle))]),
                ..WorkspaceFeedDelta::default()
            },
            cx,
        );
        assert!(changes.any() && changes.searches && changes.review(scope));
        assert!(!changes.folder_suggestions && !changes.file_operations);
        assert!(changes.trees.is_empty());
        store.read_with(cx, |store, _| {
            assert_eq!(
                store.project_searches().get(&project),
                Some(&ProjectSearchState::Idle)
            );
        });

        let changes = apply(
            WorkspaceFeedDelta {
                project_searches: HashMap::from([(project, None)]),
                file_operation_progress: HashMap::from([(operation, None)]),
                ..WorkspaceFeedDelta::default()
            },
            cx,
        );
        assert!(changes.searches && changes.file_operations && changes.reviews.is_empty());
        store.read_with(cx, |store, _| assert!(store.project_searches().is_empty()));
        assert_eq!(published.borrow().len(), 2);
    }

    #[gpui::test]
    fn each_arriving_tree_advances_its_scope_epoch(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| WorkspaceStore::default());
        let scope = WorkspaceScope::Project(ProjectId::from_uuid(Uuid::from_u128(3)));
        let other = WorkspaceScope::Project(ProjectId::from_uuid(Uuid::from_u128(4)));
        for (round, state) in [WorkspaceTreeState::Loading, WorkspaceTreeState::NotLoaded]
            .into_iter()
            .enumerate()
        {
            let changes = store.update(cx, |store, cx| {
                store.apply_feed(
                    WorkspaceFeedDelta {
                        trees: HashMap::from([(scope, state.clone())]),
                        ..WorkspaceFeedDelta::default()
                    },
                    cx,
                )
            });
            assert_eq!(changes.trees, HashSet::from([scope]));
            store.read_with(cx, |store, _| {
                assert_eq!(store.tree_epoch(scope), round as u64 + 1);
                assert_eq!(store.tree_epoch(other), 0);
                assert_eq!(store.trees().get(&scope), Some(&state));
            });
        }
    }
}
