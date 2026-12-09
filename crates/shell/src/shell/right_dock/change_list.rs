//! The source-control change list as a flat sequence of equal-height rows.
//!
//! A repository can report thousands of changed files. The panel renders the
//! list virtually (only the rows in the viewport become elements), and the
//! rows themselves are derived once per repository state rather than once per
//! frame: grouping, tree building, sorting and totals run when the state, the
//! view mode or a folder's collapse changes, never on a plain repaint.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use gpui::UniformListScrollHandle;

use super::ReviewFileRowLayout;
use crate::review_state::RepositoryReviewState;
use crate::services::ReviewAction;
use crate::shell::ReviewFileRow;

/// A group of changes the panel lists under its own header.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::shell) enum ChangeSection {
    /// Every change against the comparison base.
    All,
    Staged,
    /// Tracked changes not yet staged plus untracked files.
    Unstaged,
}

impl ChangeSection {
    /// The stable key the section's controls are published under.
    pub(in crate::shell) const fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Staged => "staged",
            Self::Unstaged => "unstaged",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) enum ReviewChangeNode {
    Directory {
        key: String,
        name: String,
        children: Vec<ReviewChangeNode>,
    },
    File(ReviewFileRow),
}

/// One row of the list. Every variant is painted at the same height.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) enum ChangeListRow {
    Section {
        section: ChangeSection,
        count: usize,
        collapsed: bool,
    },
    Folder {
        section: ChangeSection,
        key: String,
        name: String,
        depth: usize,
        collapsed: bool,
    },
    File {
        row: ReviewFileRow,
        layout: ReviewFileRowLayout,
    },
}

#[derive(Debug)]
enum SectionBody {
    List(Vec<ReviewFileRow>),
    Tree(Vec<ReviewChangeNode>),
}

#[derive(Debug)]
struct SectionChanges {
    section: ChangeSection,
    count: usize,
    body: SectionBody,
}

/// Everything the panel derives from one repository state.
#[derive(Debug)]
pub(in crate::shell) struct ChangeListModel {
    pub(in crate::shell) additions: usize,
    pub(in crate::shell) deletions: usize,
    /// Files in the compared diff (the header's "N files").
    pub(in crate::shell) diff_count: usize,
    pub(in crate::shell) staged_count: usize,
    /// Stages every unstaged file; `None` when there is nothing to stage.
    pub(in crate::shell) stage_all: Option<Rc<ReviewAction>>,
    /// Unstages every staged file; `None` when nothing is staged.
    pub(in crate::shell) unstage_all: Option<Rc<ReviewAction>>,
    sections: Vec<SectionChanges>,
}

impl ChangeListModel {
    pub(in crate::shell) fn new(
        state: &RepositoryReviewState,
        all_changes: bool,
        tree_mode: bool,
    ) -> Self {
        let diffs = if all_changes {
            &state.snapshot.all_diffs
        } else {
            &state.snapshot.working_diffs
        };
        let (additions, deletions) = diffs.iter().fold((0, 0), |(additions, deletions), entry| {
            (
                additions + entry.diff.additions.unwrap_or(0),
                deletions + entry.diff.deletions.unwrap_or(0),
            )
        });
        let section = |section, rows: Vec<ReviewFileRow>| SectionChanges {
            section,
            count: rows.len(),
            body: if tree_mode {
                SectionBody::Tree(build_review_change_tree(rows))
            } else {
                SectionBody::List(rows)
            },
        };
        let mut model = Self {
            additions,
            deletions,
            diff_count: diffs.len(),
            staged_count: 0,
            stage_all: None,
            unstage_all: None,
            sections: Vec::new(),
        };
        if all_changes {
            let rows = diffs
                .iter()
                .map(|entry| ReviewFileRow {
                    path: entry.path.clone(),
                    status: Some(super::diff_kind_status(entry.diff.change.clone())),
                    staged: false,
                    untracked: false,
                    additions: entry.diff.additions.unwrap_or(0),
                    deletions: entry.diff.deletions.unwrap_or(0),
                })
                .collect();
            model.sections.push(section(ChangeSection::All, rows));
            return model;
        }
        let counts = diffs
            .iter()
            .map(|entry| {
                (
                    entry.path.as_str(),
                    (
                        entry.diff.additions.unwrap_or(0),
                        entry.diff.deletions.unwrap_or(0),
                    ),
                )
            })
            .collect::<HashMap<_, _>>();
        let row = |path: &str, status, staged, untracked| {
            let (additions, deletions) = counts.get(path).copied().unwrap_or_default();
            ReviewFileRow {
                path: path.to_owned(),
                status,
                staged,
                untracked,
                additions,
                deletions,
            }
        };
        let status = state.snapshot.status.as_ref().map(|status| &status.status);
        let staged = status
            .into_iter()
            .flat_map(|status| &status.staged)
            .map(|file| row(&file.path, Some(file.status), true, false))
            .collect::<Vec<_>>();
        let unstaged = status
            .into_iter()
            .flat_map(|status| &status.modified)
            .map(|file| row(&file.path, Some(file.status), false, false))
            .chain(
                status
                    .into_iter()
                    .flat_map(|status| &status.untracked)
                    .map(|path| row(path, None, false, true)),
            )
            .collect::<Vec<_>>();
        let paths = |rows: &[ReviewFileRow]| rows.iter().map(|row| row.path.clone()).collect();
        model.staged_count = staged.len();
        model.unstage_all =
            (!staged.is_empty()).then(|| Rc::new(ReviewAction::Unstage(paths(&staged))));
        model.stage_all =
            (!unstaged.is_empty()).then(|| Rc::new(ReviewAction::Stage(paths(&unstaged))));
        model.sections.push(section(ChangeSection::Staged, staged));
        model
            .sections
            .push(section(ChangeSection::Unstaged, unstaged));
        model
    }

    /// Whether the list has no file at all.
    pub(in crate::shell) fn is_empty(&self) -> bool {
        self.sections.iter().all(|section| section.count == 0)
    }

    /// The visible rows under `collapse`: a header per section, then its
    /// files (or folders and files) unless the section is collapsed.
    pub(in crate::shell) fn rows(&self, collapse: &ChangeListCollapse) -> Vec<ChangeListRow> {
        let mut rows = Vec::new();
        for changes in &self.sections {
            let collapsed = collapse.sections.contains(&changes.section);
            rows.push(ChangeListRow::Section {
                section: changes.section,
                count: changes.count,
                collapsed,
            });
            if collapsed {
                continue;
            }
            match &changes.body {
                SectionBody::List(files) => {
                    rows.extend(files.iter().map(|row| ChangeListRow::File {
                        row: row.clone(),
                        layout: ReviewFileRowLayout::List,
                    }))
                }
                SectionBody::Tree(nodes) => {
                    push_tree_rows(&mut rows, changes.section, nodes, 0, collapse)
                }
            }
        }
        rows
    }
}

fn push_tree_rows(
    rows: &mut Vec<ChangeListRow>,
    section: ChangeSection,
    nodes: &[ReviewChangeNode],
    depth: usize,
    collapse: &ChangeListCollapse,
) {
    for node in nodes {
        match node {
            ReviewChangeNode::File(row) => rows.push(ChangeListRow::File {
                row: row.clone(),
                layout: ReviewFileRowLayout::Tree { depth },
            }),
            ReviewChangeNode::Directory {
                key,
                name,
                children,
            } => {
                let collapsed = collapse.folders.contains(&(section, key.clone()));
                rows.push(ChangeListRow::Folder {
                    section,
                    key: key.clone(),
                    name: name.clone(),
                    depth,
                    collapsed,
                });
                if !collapsed {
                    push_tree_rows(rows, section, children, depth + 1, collapse);
                }
            }
        }
    }
}

/// Which sections and folders the user folded.
#[derive(Debug, Default)]
pub(in crate::shell) struct ChangeListCollapse {
    sections: HashSet<ChangeSection>,
    folders: HashSet<(ChangeSection, String)>,
}

/// What a frame paints from: the derived model, its visible rows and the
/// list's scroll position.
#[derive(Clone)]
pub(in crate::shell) struct ChangeListView {
    pub(in crate::shell) model: Rc<ChangeListModel>,
    pub(in crate::shell) rows: Rc<[ChangeListRow]>,
    pub(in crate::shell) scroll: UniformListScrollHandle,
}

struct Derived {
    /// The state the model was derived from. Held so the pointer comparison
    /// cannot be fooled by a freed and reused allocation.
    review: Arc<RepositoryReviewState>,
    all_changes: bool,
    tree_mode: bool,
    model: Rc<ChangeListModel>,
    rows: Option<Rc<[ChangeListRow]>>,
}

/// One repository's list: what is folded, where it is scrolled, and the rows
/// last derived for it.
#[derive(Default)]
pub(in crate::shell) struct ChangeListState {
    collapse: ChangeListCollapse,
    scroll: UniformListScrollHandle,
    derived: Option<Derived>,
}

impl ChangeListState {
    /// The model and rows for `review`, derived again only when the state,
    /// the compared diff or the view mode differs from the last call.
    pub(in crate::shell) fn view(
        &mut self,
        review: &Arc<RepositoryReviewState>,
        all_changes: bool,
        tree_mode: bool,
    ) -> ChangeListView {
        let fresh = self.derived.as_ref().is_some_and(|derived| {
            Arc::ptr_eq(&derived.review, review)
                && derived.all_changes == all_changes
                && derived.tree_mode == tree_mode
        });
        if !fresh {
            self.derived = Some(Derived {
                review: review.clone(),
                all_changes,
                tree_mode,
                model: Rc::new(ChangeListModel::new(review, all_changes, tree_mode)),
                rows: None,
            });
        }
        let derived = self.derived.as_mut().expect("derived above");
        let rows = derived
            .rows
            .get_or_insert_with(|| derived.model.rows(&self.collapse).into())
            .clone();
        ChangeListView {
            model: derived.model.clone(),
            rows,
            scroll: self.scroll.clone(),
        }
    }

    #[cfg(test)]
    pub(in crate::shell) fn scroll_handle(&self) -> UniformListScrollHandle {
        self.scroll.clone()
    }

    pub(in crate::shell) fn toggle_section(&mut self, section: ChangeSection) {
        if !self.collapse.sections.remove(&section) {
            self.collapse.sections.insert(section);
        }
        self.invalidate_rows();
    }

    pub(in crate::shell) fn toggle_folder(&mut self, section: ChangeSection, key: String) {
        let token = (section, key);
        if !self.collapse.folders.remove(&token) {
            self.collapse.folders.insert(token);
        }
        self.invalidate_rows();
    }

    fn invalidate_rows(&mut self) {
        if let Some(derived) = &mut self.derived {
            derived.rows = None;
        }
    }
}

#[derive(Default)]
struct DirectoryBuilder {
    directories: Vec<(String, DirectoryBuilder)>,
    index: HashMap<String, usize>,
    files: Vec<ReviewFileRow>,
}

impl DirectoryBuilder {
    fn insert(&mut self, segments: &[&str], row: ReviewFileRow) {
        let [segment, remaining @ ..] = segments else {
            self.files.push(row);
            return;
        };
        if remaining.is_empty() {
            self.files.push(row);
            return;
        }
        let index = match self.index.get(*segment) {
            Some(&index) => index,
            None => {
                self.directories
                    .push(((*segment).to_owned(), DirectoryBuilder::default()));
                self.index
                    .insert((*segment).to_owned(), self.directories.len() - 1);
                self.directories.len() - 1
            }
        };
        self.directories[index].1.insert(remaining, row);
    }

    /// Folders first, then files, each ordered case-insensitively; a folder
    /// whose only child is a folder merges into it (`src/a/b`).
    fn into_nodes(self, parent_key: &str) -> Vec<ReviewChangeNode> {
        let Self {
            mut directories,
            mut files,
            ..
        } = self;
        directories.sort_by_cached_key(|(name, _)| name.to_lowercase());
        files.sort_by_cached_key(|row| row.path.to_lowercase());
        let mut nodes = Vec::with_capacity(directories.len() + files.len());
        for (mut name, mut directory) in directories {
            let mut key = if parent_key.is_empty() {
                name.clone()
            } else {
                format!("{parent_key}/{name}")
            };
            while directory.files.is_empty() && directory.directories.len() == 1 {
                let (child_name, child) = directory.directories.pop().expect("one child");
                key = format!("{key}/{child_name}");
                name = format!("{name}/{child_name}");
                directory = child;
            }
            let children = directory.into_nodes(&key);
            nodes.push(ReviewChangeNode::Directory {
                key,
                name,
                children,
            });
        }
        nodes.extend(files.into_iter().map(ReviewChangeNode::File));
        nodes
    }
}

/// The changed files as folders and files. Linear in the number of path
/// segments plus the sort, so a repository with thousands of changes builds
/// its tree in milliseconds.
pub(in crate::shell) fn build_review_change_tree(
    rows: Vec<ReviewFileRow>,
) -> Vec<ReviewChangeNode> {
    let mut root = DirectoryBuilder::default();
    for row in rows {
        let path = row.path.clone();
        let mut segments = path
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect::<Vec<_>>();
        if segments.is_empty() {
            segments.push(if path.is_empty() { "(unknown)" } else { &path });
        }
        root.insert(&segments, row);
    }
    root.into_nodes("")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review_state::ReviewSnapshot;

    fn row(path: &str) -> ReviewFileRow {
        ReviewFileRow {
            path: path.into(),
            status: Some(backend_protocol::FileChangeStatus::Modified),
            staged: false,
            untracked: false,
            additions: 0,
            deletions: 0,
        }
    }

    fn state(staged: &[&str], modified: &[&str], untracked: &[&str]) -> Arc<RepositoryReviewState> {
        let file = |path: &&str| serde_json::json!({"path": path, "status": "modified"});
        let working_diffs = modified
            .iter()
            .map(|path| diff_entry(path, backend_protocol::DiffChangeKind::Modified, 2, 1))
            .collect();
        Arc::new(RepositoryReviewState {
            snapshot: ReviewSnapshot {
                status: Some(
                    serde_json::from_value(serde_json::json!({
                        "status": {
                            "staged": staged.iter().map(file).collect::<Vec<_>>(),
                            "modified": modified.iter().map(file).collect::<Vec<_>>(),
                            "untracked": untracked,
                            "hasChanges": true,
                        },
                        "currentBranch": "main",
                        "commitsAhead": 0,
                        "commitsBehind": 0,
                    }))
                    .expect("a status"),
                ),
                working_diffs,
                ..Default::default()
            },
            ..Default::default()
        })
    }

    fn diff_entry(
        path: &str,
        change: backend_protocol::DiffChangeKind,
        additions: usize,
        deletions: usize,
    ) -> backend_protocol::WorkingDiffEntry {
        backend_protocol::WorkingDiffEntry {
            path: path.into(),
            diff: backend_protocol::Diff {
                change,
                old_path: None,
                new_path: None,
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

    fn labels(rows: &[ChangeListRow]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                ChangeListRow::Section { section, count, .. } => {
                    format!("[{}:{count}]", section.key())
                }
                ChangeListRow::Folder { name, depth, .. } => format!("{depth}:{name}/"),
                ChangeListRow::File { row, layout } => match layout {
                    ReviewFileRowLayout::List => row.path.clone(),
                    ReviewFileRowLayout::Tree { depth } => format!("{depth}:{}", row.path),
                },
            })
            .collect()
    }

    #[test]
    fn tree_compacts_directory_chains_and_sorts_folders_first() {
        let tree = build_review_change_tree(vec![
            row("z-root.txt"),
            row("src/a/b/z.rs"),
            row("src/a/b/a.rs"),
        ]);
        assert_eq!(tree.len(), 2);
        let ReviewChangeNode::Directory {
            key,
            name,
            children,
        } = &tree[0]
        else {
            panic!("directories sort before root files")
        };
        assert_eq!(key, "src/a/b");
        assert_eq!(name, "src/a/b");
        assert_eq!(
            children
                .iter()
                .map(|node| match node {
                    ReviewChangeNode::File(row) => row.path.as_str(),
                    ReviewChangeNode::Directory { .. } => "directory",
                })
                .collect::<Vec<_>>(),
            ["src/a/b/a.rs", "src/a/b/z.rs"]
        );
        assert!(matches!(&tree[1], ReviewChangeNode::File(row) if row.path == "z-root.txt"));
    }

    #[test]
    fn tree_keys_nested_folders_by_their_full_path() {
        let tree = build_review_change_tree(vec![
            row("docs/B/one.md"),
            row("docs/a/two.md"),
            row("docs/top.md"),
        ]);
        let collapse = ChangeListCollapse::default();
        let mut rows = Vec::new();
        push_tree_rows(&mut rows, ChangeSection::Unstaged, &tree, 0, &collapse);
        assert_eq!(
            labels(&rows),
            [
                "0:docs/",
                "1:a/",
                "2:docs/a/two.md",
                "1:B/",
                "2:docs/B/one.md",
                "1:docs/top.md"
            ]
        );
        let keys = rows
            .iter()
            .filter_map(|row| match row {
                ChangeListRow::Folder { key, .. } => Some(key.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(keys, ["docs", "docs/a", "docs/B"]);
    }

    #[test]
    fn model_lists_staged_then_unstaged_with_untracked_and_totals() {
        let model = ChangeListModel::new(
            &state(&["s.rs"], &["m.rs", "n.rs"], &["new.txt"]),
            false,
            false,
        );
        assert_eq!(
            labels(&model.rows(&ChangeListCollapse::default())),
            [
                "[staged:1]",
                "s.rs",
                "[unstaged:3]",
                "m.rs",
                "n.rs",
                "new.txt"
            ]
        );
        assert_eq!((model.additions, model.deletions), (4, 2));
        assert_eq!(model.diff_count, 2);
        assert_eq!(model.staged_count, 1);
        assert_eq!(
            model.stage_all.as_deref(),
            Some(&ReviewAction::Stage(vec![
                "m.rs".into(),
                "n.rs".into(),
                "new.txt".into()
            ]))
        );
        assert_eq!(
            model.unstage_all.as_deref(),
            Some(&ReviewAction::Unstage(vec!["s.rs".into()]))
        );
    }

    #[test]
    fn model_carries_each_files_line_counts_from_the_diff() {
        let model = ChangeListModel::new(&state(&[], &["m.rs"], &[]), false, false);
        let rows = model.rows(&ChangeListCollapse::default());
        let ChangeListRow::File { row, .. } = &rows[2] else {
            panic!("a file row: {rows:?}")
        };
        assert_eq!((row.additions, row.deletions), (2, 1));
    }

    #[test]
    fn collapsing_a_section_or_folder_hides_only_what_it_holds() {
        let review = state(&["a/s.rs"], &["a/b/m.rs", "a/c/n.rs"], &[]);
        let mut list = ChangeListState::default();
        assert_eq!(
            labels(&list.view(&review, false, true).rows),
            [
                "[staged:1]",
                "0:a/",
                "1:a/s.rs",
                "[unstaged:2]",
                "0:a/",
                "1:b/",
                "2:a/b/m.rs",
                "1:c/",
                "2:a/c/n.rs"
            ]
        );
        list.toggle_section(ChangeSection::Staged);
        list.toggle_folder(ChangeSection::Unstaged, "a/b".into());
        assert!(matches!(
            list.view(&review, false, true).rows[0],
            ChangeListRow::Section {
                collapsed: true,
                ..
            }
        ));
        assert_eq!(
            labels(&list.view(&review, false, true).rows),
            [
                "[staged:1]",
                "[unstaged:2]",
                "0:a/",
                "1:b/",
                "1:c/",
                "2:a/c/n.rs"
            ]
        );
        list.toggle_folder(ChangeSection::Unstaged, "a/b".into());
        assert_eq!(
            labels(&list.view(&review, false, true).rows)[3..],
            ["1:b/", "2:a/b/m.rs", "1:c/", "2:a/c/n.rs"],
            "unfolding brings the folder's files back"
        );
    }

    #[test]
    fn the_view_is_derived_once_per_state_and_mode() {
        let review = state(&[], &["m.rs"], &[]);
        let mut list = ChangeListState::default();
        let first = list.view(&review, false, false);
        let again = list.view(&review, false, false);
        assert!(Rc::ptr_eq(&first.model, &again.model));
        assert!(Rc::ptr_eq(&first.rows, &again.rows));

        let tree = list.view(&review, false, true);
        assert!(!Rc::ptr_eq(&first.model, &tree.model));

        // A new state (the store copies on write) is a new derivation, even
        // when its contents compare equal.
        let refreshed = Arc::new((*review).clone());
        let next = list.view(&refreshed, false, true);
        assert!(!Rc::ptr_eq(&tree.model, &next.model));

        // Folding re-derives the rows, not the model.
        list.toggle_section(ChangeSection::Unstaged);
        let folded = list.view(&refreshed, false, true);
        assert!(Rc::ptr_eq(&next.model, &folded.model));
        assert!(!Rc::ptr_eq(&next.rows, &folded.rows));
    }

    #[test]
    fn all_changes_lists_the_branch_diff_in_one_section() {
        let mut review = (*state(&[], &[], &[])).clone();
        review.snapshot.all_diffs = vec![diff_entry(
            "lib.rs",
            backend_protocol::DiffChangeKind::Added,
            7,
            0,
        )];
        let model = ChangeListModel::new(&review, true, false);
        let rows = model.rows(&ChangeListCollapse::default());
        assert_eq!(labels(&rows), ["[all:1]", "lib.rs"]);
        assert!(model.stage_all.is_none() && model.unstage_all.is_none());
        assert_eq!(
            (model.additions, model.deletions, model.diff_count),
            (7, 0, 1)
        );
    }

    #[test]
    fn thousands_of_sibling_folders_build_without_a_scan_per_file() {
        // Each file used to scan every sibling folder before inserting itself,
        // quadratic in the folder count; the builder indexes folders by name.
        let rows = (0..20_000)
            .map(|index| row(&format!("assets/{index:05}/figure.png")))
            .collect::<Vec<_>>();
        let started = std::time::Instant::now();
        let tree = build_review_change_tree(rows);
        let ReviewChangeNode::Directory { children, .. } = &tree[0] else {
            panic!("one folder")
        };
        assert_eq!(children.len(), 20_000);
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "{:?}",
            started.elapsed()
        );
    }
}
