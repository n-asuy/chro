//! Visible file rows are a data projection, shared by painting, keyboard
//! navigation and accessibility rather than traversed for each consumer.

use crate::files_state::{VisibleFileRow, WorkspaceTree};
use backend_protocol::WorkspaceScope;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};

#[derive(Default)]
pub(in crate::shell) struct FileTreeRows {
    entries: RefCell<HashMap<WorkspaceScope, RowProjection>>,
}

struct RowProjection {
    epoch: u64,
    revision: u64,
    expanded: HashSet<String>,
    root: Option<(String, bool)>,
    rows: Arc<Vec<VisibleFileRow>>,
}

impl FileTreeRows {
    pub(in crate::shell) fn project(
        &self,
        tree: &WorkspaceTree,
        epoch: u64,
        expanded: &HashSet<String>,
        root: Option<(&str, bool)>,
    ) -> Arc<Vec<VisibleFileRow>> {
        let mut entries = self.entries.borrow_mut();
        if let Some(previous) = entries.get(&tree.scope) {
            if previous.epoch == epoch
                && previous.revision == tree.revision
                && previous.expanded == *expanded
                && previous
                    .root
                    .as_ref()
                    .map(|(name, collapsed)| (name.as_str(), *collapsed))
                    == root
            {
                return previous.rows.clone();
            }
        }
        let mut rows = tree.visible_rows(expanded);
        if let Some((name, collapsed)) = root {
            let split = rows
                .iter()
                .position(|row| Path::new(&row.relative_path).is_absolute())
                .unwrap_or(rows.len());
            let extras = rows.split_off(split);
            if collapsed {
                rows.clear();
            }
            for row in &mut rows {
                row.depth += 1;
            }
            rows.insert(
                0,
                VisibleFileRow {
                    relative_path: String::new(),
                    display_name: name.into(),
                    depth: 0,
                    is_directory: true,
                    is_expanded: !collapsed,
                    is_hydrated: true,
                    is_loading: false,
                    has_children: !tree.roots.is_empty(),
                    size: None,
                    modified_at: None,
                    created_at: None,
                },
            );
            rows.extend(extras);
        }
        let rows = Arc::new(rows);
        entries.insert(
            tree.scope,
            RowProjection {
                epoch,
                revision: tree.revision,
                expanded: expanded.clone(),
                root: root.map(|(name, collapsed)| (name.to_string(), collapsed)),
                rows: rows.clone(),
            },
        );
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use backend_protocol::{ProjectId, WorkspaceScope};

    #[test]
    fn repeated_file_tree_consumers_share_rows_and_all_data_changes_invalidate() {
        let scope = WorkspaceScope::Project(ProjectId::from_uuid(uuid::Uuid::from_u128(1)));
        let tree = WorkspaceTree::from_changed_paths(scope, &["src/old.rs".into()]);
        let rows = FileTreeRows::default();
        let expanded = HashSet::from(["src".into()]);
        let first = rows.project(&tree, 1, &expanded, Some(("repo", false)));
        for _ in 0..100 {
            assert!(Arc::ptr_eq(
                &first,
                &rows.project(&tree, 1, &expanded, Some(("repo", false)))
            ));
        }
        let collapsed = rows.project(&tree, 1, &expanded, Some(("repo", true)));
        assert_eq!(collapsed.len(), 1);
        assert!(!collapsed[0].is_expanded);
        let renamed = rows.project(&tree, 1, &expanded, Some(("renamed", false)));
        assert_eq!(renamed[0].display_name, "renamed");
        let folded = rows.project(&tree, 1, &HashSet::new(), Some(("repo", false)));
        assert_eq!(folded.len(), 2);
        // A replacement feed may carry the same internal revision number.
        let replacement = WorkspaceTree::from_changed_paths(scope, &["new.rs".into()]);
        let replaced = rows.project(&replacement, 2, &expanded, Some(("repo", false)));
        assert!(replaced.iter().any(|row| row.relative_path == "new.rs"));
        assert!(first.iter().any(|row| row.relative_path == "src/old.rs"));
        let changed_only = rows.project(&tree, 2, &expanded, None);
        assert_eq!(changed_only[0].relative_path, "src");
    }
}
