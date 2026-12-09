//! Changed-path trees are projections of review data, shared by the panel,
//! row drag payloads, accessibility and reveal operations. Each projection
//! also carries what the Files panel shows about the change: the status of
//! every changed file, which folders hold one, and the run's diff totals.

use crate::files_state::WorkspaceTree;
use backend_protocol::{DecorationStatus, DiffChangeKind, WorkingDiffEntry, WorkspaceScope};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

#[derive(Default)]
pub(in crate::shell) struct ChangedFileTrees {
    trees: RefCell<HashMap<WorkspaceScope, ChangedTree>>,
}

/// One changed file as the Files panel needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ChangedEntry {
    path: String,
    status: DecorationStatus,
    additions: usize,
    deletions: usize,
}

impl From<&WorkingDiffEntry> for ChangedEntry {
    fn from(entry: &WorkingDiffEntry) -> Self {
        Self {
            path: entry.path.clone(),
            status: decoration_status(&entry.diff.change),
            additions: entry.diff.additions.unwrap_or(0),
            deletions: entry.diff.deletions.unwrap_or(0),
        }
    }
}

/// Totals for the scope control in the Files panel header.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::shell) struct ChangeSummary {
    pub files: usize,
    pub additions: usize,
    pub deletions: usize,
}

struct ChangedTree {
    entries: Vec<ChangedEntry>,
    tree: Rc<WorkspaceTree>,
    files: HashMap<String, DecorationStatus>,
    folders: HashSet<String>,
    summary: ChangeSummary,
}

impl ChangedTree {
    fn new(scope: WorkspaceScope, entries: Vec<ChangedEntry>, revision: u64) -> Self {
        let paths = entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();
        let mut tree = WorkspaceTree::from_changed_paths(scope, &paths);
        tree.revision = revision;
        let folders = entries
            .iter()
            .flat_map(|entry| {
                entry
                    .path
                    .match_indices('/')
                    .map(|(end, _)| entry.path[..end].to_string())
            })
            .collect();
        let files = entries
            .iter()
            .map(|entry| (entry.path.clone(), entry.status))
            .collect();
        let summary = ChangeSummary {
            files: entries.len(),
            additions: entries.iter().map(|entry| entry.additions).sum(),
            deletions: entries.iter().map(|entry| entry.deletions).sum(),
        };
        Self {
            entries,
            tree: Rc::new(tree),
            files,
            folders,
            summary,
        }
    }
}

fn decoration_status(change: &DiffChangeKind) -> DecorationStatus {
    match change {
        DiffChangeKind::Added => DecorationStatus::Added,
        DiffChangeKind::Deleted => DecorationStatus::Deleted,
        DiffChangeKind::Modified => DecorationStatus::Modified,
        DiffChangeKind::Renamed => DecorationStatus::Renamed,
        DiffChangeKind::Copied => DecorationStatus::Copied,
        DiffChangeKind::PermissionChange => DecorationStatus::TypeChange,
    }
}

impl ChangedFileTrees {
    pub(in crate::shell) fn sync(&mut self, reviews: &crate::review_state::ReviewStore) {
        for (scope, cached) in self.trees.get_mut() {
            if let WorkspaceScope::Run(run) = scope {
                if reviews
                    .state(backend_protocol::GitScope::Run(*run))
                    .is_none()
                    && !cached.entries.is_empty()
                {
                    let revision = cached.tree.revision.wrapping_add(1);
                    *cached = ChangedTree::new(*scope, Vec::new(), revision);
                }
            }
        }
        for scope in reviews.scopes() {
            if let backend_protocol::GitScope::Run(run) = scope {
                let diffs = reviews
                    .state(scope)
                    .map(|review| review.live_run_diffs.as_slice())
                    .unwrap_or_default();
                self.update(WorkspaceScope::Run(run), diffs);
            }
        }
    }

    pub(in crate::shell) fn update(&mut self, scope: WorkspaceScope, diffs: &[WorkingDiffEntry]) {
        let entries = diffs.iter().map(ChangedEntry::from).collect::<Vec<_>>();
        let trees = self.trees.get_mut();
        if trees
            .get(&scope)
            .is_some_and(|previous| previous.entries == entries)
        {
            return;
        }
        let revision = trees
            .get(&scope)
            .map_or(1, |previous| previous.tree.revision.wrapping_add(1));
        trees.insert(scope, ChangedTree::new(scope, entries, revision));
    }

    fn with<R>(&self, scope: WorkspaceScope, read: impl FnOnce(&ChangedTree) -> R) -> R {
        read(
            self.trees
                .borrow_mut()
                .entry(scope)
                .or_insert_with(|| ChangedTree::new(scope, Vec::new(), 0)),
        )
    }

    pub(in crate::shell) fn get(&self, scope: WorkspaceScope) -> Rc<WorkspaceTree> {
        self.with(scope, |changed| changed.tree.clone())
    }

    pub(in crate::shell) fn summary(&self, scope: WorkspaceScope) -> ChangeSummary {
        self.with(scope, |changed| changed.summary)
    }

    /// The change at `path`: a file's own status, or `Modified` for a folder
    /// that holds a changed file.
    pub(in crate::shell) fn status(
        &self,
        scope: WorkspaceScope,
        path: &str,
        is_directory: bool,
    ) -> Option<DecorationStatus> {
        self.with(scope, |changed| {
            if is_directory {
                changed
                    .folders
                    .contains(path)
                    .then_some(DecorationStatus::Modified)
            } else {
                changed.files.get(path).copied()
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use backend_protocol::{Diff, RunId, WorkspaceScope};
    use std::rc::Rc;

    fn run(id: u128) -> WorkspaceScope {
        WorkspaceScope::Run(RunId::from_uuid(uuid::Uuid::from_u128(id)))
    }

    fn diff(
        path: &str,
        change: DiffChangeKind,
        additions: usize,
        deletions: usize,
    ) -> WorkingDiffEntry {
        WorkingDiffEntry {
            path: path.into(),
            diff: Diff {
                change,
                old_path: None,
                new_path: Some(path.into()),
                old_content: None,
                new_content: None,
                content_omitted: true,
                additions: Some(additions),
                deletions: Some(deletions),
                is_binary: false,
                content_signature: None,
            },
        }
    }

    fn modified(path: &str) -> WorkingDiffEntry {
        diff(path, DiffChangeKind::Modified, 1, 0)
    }

    #[test]
    fn replacing_the_review_store_clears_removed_scopes_without_reusing_a_row_revision() {
        let scope = run(1);
        let mut trees = ChangedFileTrees::default();
        trees.update(scope, &[modified("old.rs")]);
        let previous = trees.get(scope);
        trees.sync(&crate::review_state::ReviewStore::default());
        let empty = trees.get(scope);
        assert!(empty.roots.is_empty());
        assert_ne!(previous.revision, empty.revision);
        assert_eq!(trees.summary(scope), ChangeSummary::default());
        assert_eq!(trees.status(scope, "old.rs", false), None);
    }

    #[test]
    fn unchanged_paths_reuse_the_tree_and_changed_paths_replace_it() {
        let scope = run(1);
        let mut trees = ChangedFileTrees::default();
        trees.update(scope, &[modified("src/old.rs")]);
        let first = trees.get(scope);
        for _ in 0..100 {
            trees.update(scope, &[modified("src/old.rs")]);
            assert!(Rc::ptr_eq(&first, &trees.get(scope)));
        }
        trees.update(scope, &[modified("src/new.rs")]);
        let changed = trees.get(scope);
        assert!(!Rc::ptr_eq(&first, &changed));
        assert!(changed.node("src/new.rs").is_some());
        assert!(changed.node("src/old.rs").is_none());
        assert!(first.node("src/old.rs").is_some());
        trees.update(scope, &[]);
        assert!(trees.get(scope).roots.is_empty());
    }

    #[test]
    fn cold_empty_trees_are_shared_and_runs_do_not_alias() {
        let trees = ChangedFileTrees::default();
        let first = run(1);
        let second = run(2);
        assert!(Rc::ptr_eq(&trees.get(first), &trees.get(first)));
        assert_eq!(trees.get(second).scope, second);
        assert!(!Rc::ptr_eq(&trees.get(first), &trees.get(second)));
    }

    #[test]
    fn files_carry_their_change_and_every_ancestor_folder_is_marked() {
        let scope = run(1);
        let mut trees = ChangedFileTrees::default();
        trees.update(
            scope,
            &[
                diff("docs/design/plan.md", DiffChangeKind::Added, 40, 0),
                diff("apps/desktop/build.rs", DiffChangeKind::Modified, 3, 2),
                diff("old.txt", DiffChangeKind::Deleted, 0, 9),
            ],
        );
        assert_eq!(
            trees.status(scope, "docs/design/plan.md", false),
            Some(DecorationStatus::Added)
        );
        assert_eq!(
            trees.status(scope, "old.txt", false),
            Some(DecorationStatus::Deleted)
        );
        for folder in ["docs", "docs/design", "apps", "apps/desktop"] {
            assert_eq!(
                trees.status(scope, folder, true),
                Some(DecorationStatus::Modified),
                "{folder}"
            );
        }
        assert_eq!(trees.status(scope, "crates", true), None);
        assert_eq!(trees.status(scope, "apps/desktop/main.rs", false), None);
        // A file name is never mistaken for a folder that holds changes.
        assert_eq!(trees.status(scope, "old.txt", true), None);
    }

    #[test]
    fn the_summary_counts_files_and_sums_their_lines() {
        let scope = run(1);
        let mut trees = ChangedFileTrees::default();
        let mut binary = diff("logo.png", DiffChangeKind::Added, 0, 0);
        binary.diff.additions = None;
        binary.diff.deletions = None;
        trees.update(
            scope,
            &[
                diff("a.rs", DiffChangeKind::Modified, 120, 10),
                diff("b.rs", DiffChangeKind::Added, 8, 4),
                binary,
            ],
        );
        assert_eq!(
            trees.summary(scope),
            ChangeSummary {
                files: 3,
                additions: 128,
                deletions: 14
            }
        );
        assert_eq!(trees.summary(run(2)), ChangeSummary::default());
    }

    #[test]
    fn a_new_line_count_for_the_same_paths_refreshes_the_summary() {
        let scope = run(1);
        let mut trees = ChangedFileTrees::default();
        trees.update(scope, &[diff("a.rs", DiffChangeKind::Modified, 1, 0)]);
        trees.update(scope, &[diff("a.rs", DiffChangeKind::Modified, 5, 2)]);
        assert_eq!(trees.summary(scope).additions, 5);
        assert_eq!(trees.summary(scope).deletions, 2);
    }

    #[test]
    #[ignore = "explicit projection cost measurement; no timing assertions"]
    fn measure_changed_tree_projection_cost() {
        let scope = run(1);
        let diffs = (0..500)
            .map(|index| modified(&format!("src/group{}/file{index}.rs", index / 10)))
            .collect::<Vec<_>>();
        let paths = diffs
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();
        let mut trees = ChangedFileTrees::default();
        trees.update(scope, &diffs);
        let before = std::time::Instant::now();
        for _ in 0..100 {
            std::hint::black_box(WorkspaceTree::from_changed_paths(scope, &paths));
        }
        let rebuild_ms = before.elapsed().as_secs_f64() * 1_000.0 / 100.0;
        let after = std::time::Instant::now();
        for _ in 0..100 {
            std::hint::black_box(trees.get(scope));
        }
        let cached_ms = after.elapsed().as_secs_f64() * 1_000.0 / 100.0;
        println!(
            "changed_tree_projection: paths=500 queries=100 rebuild_ms_per_query={rebuild_ms:.6} cached_ms_per_query={cached_ms:.6}"
        );
    }
}
