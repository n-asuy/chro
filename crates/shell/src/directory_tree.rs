use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug)]
pub struct Address {
    pub path: String,
    pub updated_at: i64,
    pub running: bool,
    pub awaiting: bool,
}
#[derive(Clone, Copy)]
pub enum Sort {
    NameAsc,
    NameDesc,
    Recent,
}

/// One project's browsing state. Projects start on their sessions; switching
/// one to files is what loads its tree, so the panel's cost scales with the
/// projects being browsed. The state survives switching between the two.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectTree {
    pub shows_files: bool,
    pub expanded: HashSet<String>,
    revealed: HashSet<String>,
}

impl ProjectTree {
    pub fn toggle_files(&mut self) {
        self.shows_files = !self.shows_files;
    }

    pub fn toggle_directory(&mut self, path: &str) {
        if !self.expanded.remove(path) {
            self.expanded.insert(path.to_owned());
        }
    }

    /// Open the tree down to `path`, adding to what is already open.
    pub fn reveal_directory(&mut self, path: Option<&str>) {
        if let Some(path) = path {
            self.expanded.extend(ancestors(path));
        }
    }

    /// Record each session address as it appears, whichever view is shown, so
    /// the tree opens to addresses that are new since the user last looked
    /// rather than to every address the project has ever had.
    pub fn reveal_homed_directories<'a>(&mut self, paths: impl IntoIterator<Item = &'a str>) {
        for path in paths {
            if self.revealed.insert(path.to_owned()) && self.shows_files {
                self.expanded.extend(ancestors(path));
            }
        }
    }
}

/// Reveal once per focus change. Keyed on the session, not its directory, so
/// an address assigned later marks the row without moving the view.
pub fn reveal_focus<T: Eq>(
    focused: &mut Option<T>,
    next: Option<T>,
    path: Option<&str>,
    tree: &mut ProjectTree,
) {
    if *focused != next {
        if next.is_some() {
            tree.reveal_directory(path);
        }
        *focused = next;
    }
}

/// What a click on a tree row does beyond selecting it. Cmd/Ctrl-click opens a
/// file and leaves a directory folded as it was; Alt/Shift-click only selects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowActivation {
    OpenFile,
    ToggleDirectory,
}

pub fn row_activation(
    directory: bool,
    open_modifier: bool,
    select_modifier: bool,
) -> Option<RowActivation> {
    match (directory, open_modifier, select_modifier) {
        (true, true, _) | (_, false, true) => None,
        (false, _, _) => Some(RowActivation::OpenFile),
        (true, false, false) => Some(RowActivation::ToggleDirectory),
    }
}

pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}
pub fn ancestors(path: &str) -> Vec<String> {
    let mut chain = vec![String::new()];
    for segment in path.split('/').filter(|s| !s.is_empty()) {
        let previous = chain.last().unwrap();
        chain.push(if previous.is_empty() {
            segment.into()
        } else {
            format!("{previous}/{segment}")
        });
    }
    chain
}
pub fn activity(addresses: &[Address]) -> HashMap<String, bool> {
    let mut result = HashMap::new();
    for address in addresses.iter().filter(|address| address.running) {
        for dir in ancestors(&address.path) {
            *result.entry(dir).or_insert(false) |= address.awaiting;
        }
    }
    result
}

fn normalize(path: &str) -> String {
    path.replace('\\', "/").trim_matches('/').to_string()
}
fn name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or_default()
}
/// Directories before files, then case-insensitive names with an exact tie
/// break, so the order is total.
fn name_order(a: (&str, bool), b: (&str, bool)) -> Ordering {
    a.1.cmp(&b.1).then_with(|| {
        let (a, b) = (name(a.0), name(b.0));
        a.to_lowercase().cmp(&b.to_lowercase()).then(a.cmp(b))
    })
}

struct IndexNode {
    path: String,
    is_file: bool,
    /// In name order, directories first.
    children: Vec<u32>,
}

/// A project's listing nested by directory. Built once per listing, off the
/// UI thread, so deriving rows costs only the directories that are open, not
/// the size of the project.
pub struct DirectoryIndex {
    nodes: Vec<IndexNode>,
    lookup: HashMap<String, u32>,
}

impl DirectoryIndex {
    /// `entries` are `(path, is_file)`. Separators are normalized, the root
    /// entry is dropped, parents the listing omits are synthesized, and a
    /// path that is also some entry's parent is a directory.
    pub fn new<'a>(entries: impl IntoIterator<Item = (&'a str, bool)>) -> Self {
        let mut index = Self {
            nodes: vec![IndexNode {
                path: String::new(),
                is_file: false,
                children: Vec::new(),
            }],
            lookup: HashMap::from([(String::new(), 0)]),
        };
        for (path, is_file) in entries {
            let path = normalize(path);
            if !path.is_empty() {
                index.insert(&path, is_file);
            }
        }
        for id in 0..index.nodes.len() {
            let mut children = std::mem::take(&mut index.nodes[id].children);
            children.sort_by_cached_key(|&child| {
                let node = &index.nodes[child as usize];
                let name = name(&node.path);
                (node.is_file, name.to_lowercase(), name.to_owned())
            });
            index.nodes[id].children = children;
        }
        index
    }

    fn insert(&mut self, path: &str, is_file: bool) -> u32 {
        if let Some(&id) = self.lookup.get(path) {
            self.nodes[id as usize].is_file &= is_file;
            return id;
        }
        let parent = self.insert(parent(path), false);
        let id = self.nodes.len() as u32;
        self.nodes.push(IndexNode {
            path: path.to_owned(),
            is_file,
            children: Vec::new(),
        });
        self.nodes[parent as usize].children.push(id);
        self.lookup.insert(path.to_owned(), id);
        id
    }
}

/// One visible row of the map. A chain of directories that each hold only one
/// subdirectory shares a row, labelled with the joined names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub path: String,
    pub label: String,
    pub directory: bool,
    pub depth: usize,
    pub expanded: bool,
    /// A directory in the chain is the focused session's address.
    pub focused: bool,
    /// A running session lives under the row; `true` when one awaits input.
    pub activity: Option<bool>,
}

#[derive(Clone, Copy)]
struct Child<'a> {
    path: &'a str,
    is_file: bool,
}

/// The index with the session addresses laid over it: an address the listing
/// lacks (an ignored or not yet indexed directory) still gets its rows.
struct View<'a> {
    index: &'a DirectoryIndex,
    synthetic: HashMap<String, Vec<String>>,
    latest: HashMap<String, i64>,
    sort: Sort,
}

impl<'a> View<'a> {
    fn new(index: &'a DirectoryIndex, addresses: &[Address], sort: Sort) -> Self {
        let mut synthetic = HashMap::<String, Vec<String>>::new();
        let mut seen = HashSet::new();
        for address in addresses {
            for dir in ancestors(&normalize(&address.path)).into_iter().skip(1) {
                if !index.lookup.contains_key(&dir) && seen.insert(dir.clone()) {
                    synthetic
                        .entry(parent(&dir).to_owned())
                        .or_default()
                        .push(dir);
                }
            }
        }
        let mut latest = HashMap::<String, i64>::new();
        if matches!(sort, Sort::Recent) {
            for address in addresses {
                for dir in ancestors(&address.path) {
                    let time = latest.entry(dir).or_default();
                    *time = (*time).max(address.updated_at);
                }
            }
        }
        Self {
            index,
            synthetic,
            latest,
            sort,
        }
    }

    fn children(&self, dir: &str) -> Vec<Child<'_>> {
        let mut children: Vec<Child<'_>> = self
            .index
            .lookup
            .get(dir)
            .map(|&id| &self.index.nodes[id as usize].children)
            .into_iter()
            .flatten()
            .map(|&id| {
                let node = &self.index.nodes[id as usize];
                Child {
                    path: &node.path,
                    is_file: node.is_file,
                }
            })
            .collect();
        if let Some(synthetic) = self.synthetic.get(dir) {
            children.extend(synthetic.iter().map(|path| Child {
                path,
                is_file: false,
            }));
            children.sort_by(|a, b| name_order((a.path, a.is_file), (b.path, b.is_file)));
        }
        // The stable sorts below keep name order among equals.
        match self.sort {
            Sort::NameAsc => {}
            Sort::NameDesc => {
                children.reverse();
                children.sort_by_key(|child| child.is_file);
            }
            Sort::Recent => {
                let time = |child: &Child<'_>| self.latest.get(child.path).copied().unwrap_or(0);
                children.sort_by(|a, b| a.is_file.cmp(&b.is_file).then(time(b).cmp(&time(a))));
            }
        }
        children
    }

    fn walk(
        &self,
        dir: &str,
        depth: usize,
        expanded: &HashSet<String>,
        activity: &HashMap<String, bool>,
        focused: Option<&str>,
        rows: &mut Vec<Row>,
    ) {
        for head in self.children(dir) {
            let mut tail = head;
            let mut names = vec![name(head.path)];
            let mut chain = vec![head.path];
            while !tail.is_file {
                match self.children(tail.path).as_slice() {
                    [only] if !only.is_file => {
                        tail = *only;
                        names.push(name(tail.path));
                        chain.push(tail.path);
                    }
                    _ => break,
                }
            }
            let open = expanded.contains(tail.path);
            rows.push(Row {
                path: tail.path.to_owned(),
                label: names.join("/"),
                directory: !tail.is_file,
                depth,
                expanded: open,
                focused: !tail.is_file && focused.is_some_and(|path| chain.contains(&path)),
                activity: activity.get(head.path).copied(),
            });
            if open && !tail.is_file {
                self.walk(tail.path, depth + 1, expanded, activity, focused, rows);
            }
        }
    }
}

/// The rows on screen: the root's children and, below each expanded
/// directory, its own. Collapsed directories are never visited, so the cost
/// follows what is open rather than how large the project is.
pub fn rows(
    index: &DirectoryIndex,
    addresses: &[Address],
    sort: Sort,
    expanded: &HashSet<String>,
    focused: Option<&str>,
) -> Vec<Row> {
    let view = View::new(index, addresses, sort);
    let activity = activity(addresses);
    let mut rows = Vec::new();
    view.walk("", 0, expanded, &activity, focused, &mut rows);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(entries: &[(&str, bool)]) -> DirectoryIndex {
        DirectoryIndex::new(entries.iter().copied())
    }
    fn open(paths: &[&str]) -> HashSet<String> {
        paths.iter().map(|path| (*path).to_owned()).collect()
    }
    /// `(depth, label)` per row.
    fn outline(rows: &[Row]) -> Vec<(usize, &str)> {
        rows.iter()
            .map(|row| (row.depth, row.label.as_str()))
            .collect()
    }
    fn address(path: &str, updated_at: i64) -> Address {
        Address {
            path: path.into(),
            updated_at,
            running: false,
            awaiting: false,
        }
    }

    #[test]
    fn builds_parents_and_compacts_only_single_directory_chains() {
        let listing = index(&[("a\\b/c/file", true)]);
        let rows = rows(&listing, &[], Sort::NameAsc, &open(&["a/b/c"]), None);
        assert_eq!(outline(&rows), [(0, "a/b/c"), (1, "file")]);
        assert_eq!(rows[0].path, "a/b/c");
        assert!(rows[0].directory && !rows[1].directory);
        assert_eq!(rows[1].path, "a/b/c/file");
        let listing = index(&[("a/b", false), ("a/file", true)]);
        let rows = super::rows(&listing, &[], Sort::NameAsc, &open(&[]), None);
        assert_eq!(outline(&rows), [(0, "a")]);
    }

    #[test]
    fn synthetic_addresses_sort_by_rolled_up_time_with_directories_first() {
        let addresses = [
            Address {
                path: "z/new".into(),
                updated_at: 20,
                running: true,
                awaiting: false,
            },
            Address {
                path: "z/other".into(),
                updated_at: 10,
                running: true,
                awaiting: true,
            },
        ];
        let listing = index(&[("file", true), ("a", false)]);
        let rows = rows(&listing, &addresses, Sort::Recent, &open(&["z"]), None);
        assert_eq!(
            outline(&rows),
            [(0, "z"), (1, "new"), (1, "other"), (0, "a"), (0, "file")]
        );
        assert_eq!(rows[0].activity, Some(true));
        assert_eq!(rows[1].activity, Some(false));
        assert_eq!(rows[3].activity, None);
        let activity = activity(&addresses);
        assert_eq!(activity.get("z"), Some(&true));
        assert_eq!(activity.get(""), Some(&true));
        assert_eq!(activity.get("z/new"), Some(&false));
        let listing = index(&[("a", false), ("z", false)]);
        let descending = super::rows(&listing, &[], Sort::NameDesc, &open(&[]), None);
        assert_eq!(outline(&descending), [(0, "z"), (0, "a")]);
    }

    #[test]
    fn nests_entries_under_their_directories_with_directories_first() {
        let listing = index(&[
            ("README.md", true),
            ("apps", false),
            ("apps/desktop", false),
            ("apps/desktop/package.json", true),
            ("apps/cli", false),
            (".github", false),
        ]);
        let rows = rows(
            &listing,
            &[],
            Sort::NameAsc,
            &open(&["apps", "apps/desktop"]),
            None,
        );
        assert_eq!(
            outline(&rows),
            [
                (0, ".github"),
                (0, "apps"),
                (1, "cli"),
                (1, "desktop"),
                (2, "package.json"),
                (0, "README.md"),
            ]
        );
        assert_eq!(rows[4].path, "apps/desktop/package.json");
        assert!(!rows[4].directory);
    }

    #[test]
    fn synthesizes_directories_the_listing_omits() {
        let listing = index(&[("crates/server/src/lib.rs", true)]);
        let rows = rows(
            &listing,
            &[],
            Sort::NameAsc,
            &open(&["crates/server/src"]),
            None,
        );
        assert_eq!(outline(&rows), [(0, "crates/server/src"), (1, "lib.rs")]);
        assert_eq!(rows[0].path, "crates/server/src");
    }

    #[test]
    fn a_path_that_is_also_a_parent_is_a_directory() {
        let listing = index(&[("docs", true), ("docs/a.md", true)]);
        let rows = rows(&listing, &[], Sort::NameAsc, &open(&["docs"]), None);
        assert_eq!(outline(&rows), [(0, "docs"), (1, "a.md")]);
        assert!(rows[0].directory);
    }

    #[test]
    fn normalizes_separators_and_ignores_the_root_entry() {
        let listing = index(&[("", false), ("/docs/", false), ("docs\\a.md", true)]);
        let rows = rows(&listing, &[], Sort::NameAsc, &open(&["docs"]), None);
        assert_eq!(outline(&rows), [(0, "docs"), (1, "a.md")]);
        assert_eq!(rows[1].path, "docs/a.md");
    }

    #[test]
    fn sorts_descending_at_every_depth_while_keeping_directories_before_files() {
        let listing = index(&[
            ("docs/a.md", true),
            ("docs/z.md", true),
            ("docs/nested/b.md", true),
            ("apps", false),
            ("README.md", true),
        ]);
        let rows = rows(&listing, &[], Sort::NameDesc, &open(&["docs"]), None);
        assert_eq!(
            outline(&rows),
            [
                (0, "docs"),
                (1, "nested"),
                (1, "z.md"),
                (1, "a.md"),
                (0, "apps"),
                (0, "README.md"),
            ]
        );
    }

    #[test]
    fn names_order_case_insensitively_with_an_exact_tie_break() {
        let listing = index(&[("b", true), ("B", true), ("a", true), ("C", true)]);
        let rows = rows(&listing, &[], Sort::NameAsc, &open(&[]), None);
        assert_eq!(outline(&rows), [(0, "a"), (0, "B"), (0, "b"), (0, "C")]);
    }

    #[test]
    fn orders_directories_by_descendant_activity_with_alphabetical_ties() {
        let listing = index(&[
            ("apps", false),
            ("archive", false),
            ("docs/alpha.md", true),
            ("docs/zulu.md", true),
            ("docs/aaa", false),
            ("docs/japanese", false),
            ("empty", false),
        ]);
        let rows = rows(
            &listing,
            &[
                address("docs/japanese", 30),
                address("apps", 20),
                address("docs", 10),
            ],
            Sort::Recent,
            &open(&["docs"]),
            None,
        );
        assert_eq!(
            outline(&rows),
            [
                (0, "docs"),
                (1, "japanese"),
                (1, "aaa"),
                (1, "alpha.md"),
                (1, "zulu.md"),
                (0, "apps"),
                (0, "archive"),
                (0, "empty"),
            ]
        );
    }

    #[test]
    fn collapsed_directories_hide_their_expanded_descendants() {
        let listing = index(&[("a/x/f", true), ("a/y/g", true)]);
        let rows = rows(&listing, &[], Sort::NameAsc, &open(&["a/x"]), None);
        assert_eq!(outline(&rows), [(0, "a")]);
        assert!(!rows[0].expanded);
    }

    #[test]
    fn a_directory_row_is_focused_when_any_directory_of_its_chain_is() {
        let listing = index(&[("a/b/c/f", true), ("z", true)]);
        let rows = rows(&listing, &[], Sort::NameAsc, &open(&[]), Some("a/b"));
        assert_eq!(outline(&rows), [(0, "a/b/c"), (0, "z")]);
        assert!(rows[0].focused);
        assert!(!rows[1].focused);
    }

    #[test]
    fn compaction_stops_at_a_directory_with_several_subdirectories() {
        let listing = index(&[
            ("apps/desktop/src/a.ts", true),
            ("apps/desktop/tests/b.ts", true),
        ]);
        let rows = rows(&listing, &[], Sort::NameAsc, &open(&["apps/desktop"]), None);
        assert_eq!(
            outline(&rows),
            [(0, "apps/desktop"), (1, "src"), (1, "tests")]
        );
    }

    #[test]
    fn compaction_leaves_an_empty_directory_as_a_single_row() {
        let listing = index(&[("empty", false)]);
        let rows = rows(&listing, &[], Sort::NameAsc, &open(&["empty"]), None);
        assert_eq!(outline(&rows), [(0, "empty")]);
        assert!(rows[0].expanded);
    }

    #[test]
    fn a_large_listing_with_nothing_open_lists_only_the_top_level() {
        let paths: Vec<String> = (0..20_000)
            .map(|i| format!("big/d{}/f{i}.rs", i % 500))
            .chain(["small.md".to_owned()])
            .collect();
        let listing = DirectoryIndex::new(paths.iter().map(|path| (path.as_str(), true)));
        let rows = rows(&listing, &[], Sort::NameAsc, &open(&[]), None);
        assert_eq!(outline(&rows), [(0, "big"), (0, "small.md")]);
    }

    #[test]
    fn focus_reveals_once_per_session_even_when_the_address_arrives_later() {
        let mut focused = None;
        let mut tree = ProjectTree::default();
        reveal_focus(&mut focused, Some(1), Some("a/b"), &mut tree);
        assert!(tree.expanded.contains("a"));
        tree.expanded.clear();
        reveal_focus(&mut focused, Some(1), Some("later/assigned"), &mut tree);
        assert!(tree.expanded.is_empty());
        reveal_focus(&mut focused, Some(2), None, &mut tree);
        reveal_focus(&mut focused, Some(2), Some("later/assigned"), &mut tree);
        assert!(tree.expanded.is_empty());
        reveal_focus(&mut focused, Some(3), Some("c/d"), &mut tree);
        assert!(tree.expanded.contains("c"));
    }

    fn sorted(tree: &ProjectTree) -> Vec<&str> {
        let mut paths: Vec<_> = tree.expanded.iter().map(String::as_str).collect();
        paths.sort_unstable();
        paths
    }

    #[test]
    fn projects_start_on_their_sessions_so_no_tree_loads_until_asked() {
        let mut tree = ProjectTree::default();
        assert!(!tree.shows_files);
        tree.toggle_files();
        assert!(tree.shows_files);
        tree.toggle_files();
        assert!(!tree.shows_files);
    }

    #[test]
    fn directory_folding_survives_switches_between_sessions_and_files() {
        let mut tree = ProjectTree::default();
        tree.toggle_files();
        tree.toggle_directory("docs");
        tree.toggle_files();
        tree.toggle_files();
        assert!(tree.expanded.contains("docs"));
    }

    #[test]
    fn addresses_recorded_while_sessions_are_shown_do_not_expand() {
        let mut tree = ProjectTree::default();
        tree.reveal_homed_directories(["docs/nested"]);
        assert!(!tree.shows_files);
        assert!(tree.expanded.is_empty());
        tree.toggle_files();
        tree.reveal_homed_directories(["docs/nested"]);
        assert!(tree.expanded.is_empty());
    }

    #[test]
    fn addresses_first_seen_while_files_are_shown_are_revealed() {
        let mut tree = ProjectTree::default();
        tree.toggle_files();
        tree.reveal_homed_directories(["docs/nested"]);
        assert_eq!(sorted(&tree), ["", "docs", "docs/nested"]);
    }

    #[test]
    fn manual_folding_survives_repeated_task_updates() {
        let mut tree = ProjectTree::default();
        tree.toggle_files();
        tree.reveal_homed_directories(["docs/nested"]);
        tree.toggle_directory("docs");
        tree.reveal_homed_directories(["docs/nested"]);
        assert!(!tree.expanded.contains("docs"));
        tree.toggle_directory("docs");
        assert!(tree.expanded.contains("docs"));
    }

    #[test]
    fn revealing_opens_down_to_a_directory_without_switching_the_view() {
        let mut tree = ProjectTree::default();
        tree.reveal_directory(Some("crates/server/src"));
        assert!(!tree.shows_files);
        assert_eq!(
            sorted(&tree),
            ["", "crates", "crates/server", "crates/server/src"]
        );
    }

    #[test]
    fn revealing_nothing_leaves_the_state_untouched() {
        let mut tree = ProjectTree::default();
        tree.toggle_files();
        let before = tree.clone();
        tree.reveal_directory(None);
        assert_eq!(tree, before);
    }

    #[test]
    fn revealing_adds_to_what_the_user_already_opened() {
        let mut tree = ProjectTree::default();
        tree.toggle_files();
        tree.toggle_directory("docs");
        tree.reveal_directory(Some("apps"));
        assert!(tree.expanded.contains("docs"));
        assert!(tree.expanded.contains("apps"));
    }

    #[test]
    fn row_click_modifiers_follow_the_file_tree() {
        use RowActivation::{OpenFile, ToggleDirectory};
        assert_eq!(row_activation(false, false, false), Some(OpenFile));
        assert_eq!(row_activation(true, false, false), Some(ToggleDirectory));
        assert_eq!(row_activation(false, true, false), Some(OpenFile));
        assert_eq!(row_activation(true, true, false), None);
        assert_eq!(row_activation(false, false, true), None);
        assert_eq!(row_activation(true, false, true), None);
        assert_eq!(row_activation(false, true, true), Some(OpenFile));
    }

    #[test]
    fn path_helpers_address_the_root_as_the_empty_path() {
        assert_eq!(parent("README.md"), "");
        assert_eq!(parent("apps/desktop/src"), "apps/desktop");
        assert_eq!(parent(""), "");
        assert_eq!(ancestors(""), [""]);
        assert_eq!(
            ancestors("apps/desktop/src"),
            ["", "apps", "apps/desktop", "apps/desktop/src"]
        );
    }
}
