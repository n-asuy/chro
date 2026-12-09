//! Headless file-tree projection shared by the right dock and resource tabs.
//! The backend owns filesystem truth; this model only retains hydrated
//! directory pages and deterministic view state.

use std::collections::HashSet;

use backend_protocol::{ProjectEntry, WorkspaceScope};

pub const SEARCH_HISTORY_KEY: &str = "chro:search-history";
pub const SEARCH_HISTORY_LIMIT: usize = 10;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NewFileKind {
    #[default]
    Markdown,
    Excalidraw,
    Cbase,
}

impl NewFileKind {
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Markdown => "md",
            Self::Excalidraw => "excalidraw",
            Self::Cbase => "cbase",
        }
    }

    pub const fn base_name(self) -> &'static str {
        match self {
            Self::Markdown => "New file",
            Self::Excalidraw => "New drawing",
            Self::Cbase => "New database",
        }
    }
}

pub fn validate_workspace_entry_name(name: &str) -> Result<&str, &'static str> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Name is required");
    }
    if matches!(name, "." | "..") || name.contains(['/', '\\', '\0']) {
        return Err("Name cannot contain path separators");
    }
    Ok(name)
}

/// Lexically normalize a server/UI workspace path without ever allowing it to
/// escape the scoped project or run root. The containment policy rejects
/// absolute/drive/UNC paths, and leading `..` can never survive.
pub fn normalize_workspace_relative_path(path: &str) -> Option<String> {
    let path = path.trim();
    if path.is_empty()
        || path.starts_with(['/', '\\'])
        || path
            .as_bytes()
            .get(1)
            .is_some_and(|byte| *byte == b':' && path.as_bytes()[0].is_ascii_alphabetic())
        || path.chars().any(char::is_control)
    {
        return None;
    }
    let normalized_separators = path.replace('\\', "/");
    let mut components = Vec::new();
    for component in normalized_separators.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                components.pop()?;
            }
            component => components.push(component),
        }
    }
    (!components.is_empty()).then(|| components.join("/"))
}

pub fn validate_canonical_workspace_relative_path(path: &str) -> Result<(), &'static str> {
    match normalize_workspace_relative_path(path) {
        Some(normalized) if normalized == path => Ok(()),
        _ => Err("Workspace path is not a canonical relative path"),
    }
}

pub fn parent_relative_path(path: &str) -> &str {
    path.trim_matches('/')
        .rsplit_once('/')
        .map_or("", |(parent, _)| parent)
}

pub fn join_relative_path(parent: &str, name: &str) -> String {
    let parent = parent.trim_matches('/');
    if parent.is_empty() {
        name.into()
    } else {
        format!("{parent}/{name}")
    }
}

pub fn ancestor_relative_paths(path: &str) -> Vec<String> {
    let segments = path
        .trim_matches('/')
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>();
    (1..segments.len())
        .map(|length| segments[..length].join("/"))
        .collect()
}

/// Return the inclusive visible range between an anchor and target. If the
/// anchor was hidden by a folder collapse, selection falls back to the target.
pub fn visible_file_range_paths(
    visible_paths: &[String],
    anchor_path: Option<&str>,
    target_path: &str,
) -> Vec<String> {
    let Some(target_index) = visible_paths.iter().position(|path| path == target_path) else {
        return vec![target_path.to_string()];
    };
    let Some(anchor_index) =
        anchor_path.and_then(|anchor| visible_paths.iter().position(|path| path == anchor))
    else {
        return vec![target_path.to_string()];
    };
    let (start, end) = if anchor_index <= target_index {
        (anchor_index, target_index)
    } else {
        (target_index, anchor_index)
    };
    visible_paths[start..=end].to_vec()
}

/// Deduplicate file-operation targets and remove descendants whose ancestor is
/// already selected. This keeps bulk moves/deletes deterministic.
pub fn normalize_file_operation_paths(paths: &[String]) -> Vec<String> {
    let mut unique = Vec::new();
    for path in paths
        .iter()
        .map(|path| path.trim_matches('/'))
        .filter(|path| !path.is_empty())
    {
        if !unique.iter().any(|candidate| candidate == path) {
            unique.push(path.to_string());
        }
    }
    unique
        .iter()
        .filter(|path| {
            !unique.iter().any(|candidate| {
                candidate != *path
                    && path
                        .strip_prefix(candidate.as_str())
                        .is_some_and(|suffix| suffix.starts_with('/'))
            })
        })
        .cloned()
        .collect()
}

/// Preserve a multi-selection when its member is right-clicked; otherwise
/// make the context target the only selected item.
pub fn context_file_selection_paths(selected_paths: &[String], target_path: &str) -> Vec<String> {
    if selected_paths.iter().any(|path| path == target_path) {
        selected_paths.to_vec()
    } else {
        vec![target_path.to_string()]
    }
}

pub fn default_new_entry_name(
    sibling_names: impl IntoIterator<Item = impl AsRef<str>>,
    kind: Option<NewFileKind>,
) -> String {
    let siblings = sibling_names
        .into_iter()
        .map(|name| name.as_ref().to_string())
        .collect::<HashSet<_>>();
    let (base, extension) = kind.map_or(("New folder", None), |kind| {
        (kind.base_name(), Some(kind.extension()))
    });
    for counter in 1.. {
        let display = if counter == 1 {
            base.to_string()
        } else {
            format!("{base} {counter}")
        };
        let actual = extension.map_or_else(|| display.clone(), |ext| format!("{display}.{ext}"));
        if !siblings.contains(&actual) {
            return actual;
        }
    }
    unreachable!()
}

pub fn duplicate_entry_path(path: &str, sibling_names: &[String], is_file: bool) -> String {
    let path = path.trim_matches('/');
    let parent = parent_relative_path(path);
    let name = path.rsplit('/').next().unwrap_or(path);
    let (base, extension) = if is_file {
        name.rsplit_once('.')
            .filter(|(base, _)| !base.is_empty())
            .map_or((name, ""), |(base, _extension)| (base, &name[base.len()..]))
    } else {
        (name, "")
    };
    let sibling_names = sibling_names.iter().collect::<HashSet<_>>();
    for counter in 1.. {
        let copy_name = if counter == 1 {
            format!("{base} copy{extension}")
        } else {
            format!("{base} copy {counter}{extension}")
        };
        if !sibling_names.contains(&copy_name) {
            return join_relative_path(parent, &copy_name);
        }
    }
    unreachable!()
}

/// Resolve the backend rename destination for an internal file-tree drop.
/// `Ok(None)` is an intentional same-directory no-op; errors match the two
/// user-visible rejection cases in the original tree store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InternalFileDropMode {
    Move,
    Copy,
}

pub fn plan_internal_file_drop(
    source_path: &str,
    source_is_directory: bool,
    target_path: &str,
    target_is_directory: bool,
    target_sibling_names: &[String],
    mode: InternalFileDropMode,
) -> Result<Option<String>, &'static str> {
    let source = source_path.trim_matches('/');
    let target = target_path.trim_matches('/');
    let target_parent = if target_is_directory {
        target
    } else {
        parent_relative_path(target)
    };
    if source == target_parent
        || (source_is_directory
            && target_parent
                .strip_prefix(source)
                .is_some_and(|suffix| suffix.starts_with('/')))
    {
        return Err("A folder cannot be moved into itself");
    }
    let name = source.rsplit('/').next().unwrap_or(source);
    let destination = join_relative_path(target_parent, name);
    if mode == InternalFileDropMode::Copy {
        if destination == source || target_sibling_names.iter().any(|sibling| sibling == name) {
            return Ok(Some(duplicate_entry_path(
                &destination,
                target_sibling_names,
                !source_is_directory,
            )));
        }
        return Ok(Some(destination));
    }
    if destination == source {
        return Ok(None);
    }
    if target_sibling_names.iter().any(|sibling| sibling == name) {
        return Err("A file with that name already exists in the target folder");
    }
    Ok(Some(destination))
}

/// Browser `File` drops in the original preserve the supplied basename and
/// resolve collisions with `name (n).ext`. This helper also makes collisions
/// between files in the same multi-file drop deterministic.
pub fn unique_external_file_name(original_name: &str, occupied: &mut HashSet<String>) -> String {
    if occupied.insert(original_name.to_string()) {
        return original_name.to_string();
    }
    let (base, extension) = original_name
        .rfind('.')
        .filter(|index| *index > 0)
        .map_or((original_name, ""), |index| {
            (&original_name[..index], &original_name[index..])
        });
    for counter in 1.. {
        let candidate = format!("{base} ({counter}){extension}");
        if occupied.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!()
}

pub fn external_file_is_text(path: &std::path::Path, bytes: &[u8]) -> bool {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(extension.as_str(), "md" | "txt" | "json" | "yaml" | "yml")
        || (!bytes.contains(&0) && std::str::from_utf8(bytes).is_ok())
}

pub fn initial_file_content(kind: NewFileKind, parent: &str) -> String {
    match kind {
        NewFileKind::Markdown => String::new(),
        NewFileKind::Excalidraw => "{\n  \"type\": \"excalidraw\",\n  \"version\": 2,\n  \"source\": \"chro\",\n  \"elements\": [],\n  \"appState\": {\n    \"viewBackgroundColor\": \"#ffffff\",\n    \"gridSize\": null\n  },\n  \"files\": {},\n  \"fileRefs\": {}\n}".into(),
        NewFileKind::Cbase => {
            let parent = parent.trim_matches('/').replace('\\', "/");
            let include = if parent.is_empty() {
                "**/*.md".to_string()
            } else {
                format!("{parent}/**/*.md")
            };
            format!(
                "version: 1\nname: \"Untitled\"\ndataset:\n  include: [\"{include}\"]\nproperties:\n  title:\n    key: \"title\"\n    type: \"text\"\nviews:\n  - id: default\n    name: \"All\"\n    type: \"table\"\n    default: true\n"
            )
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchSort {
    #[default]
    Relevance,
    ModifiedDesc,
    ModifiedAsc,
    NameAsc,
    NameDesc,
    PathAsc,
    PathDesc,
}

impl SearchSort {
    pub const ALL: [Self; 7] = [
        Self::Relevance,
        Self::ModifiedDesc,
        Self::ModifiedAsc,
        Self::NameAsc,
        Self::NameDesc,
        Self::PathAsc,
        Self::PathDesc,
    ];

    pub const fn wire(self) -> &'static str {
        match self {
            Self::Relevance => "relevance",
            Self::ModifiedDesc => "modified-desc",
            Self::ModifiedAsc => "modified-asc",
            Self::NameAsc => "name-asc",
            Self::NameDesc => "name-desc",
            Self::PathAsc => "path-asc",
            Self::PathDesc => "path-desc",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Relevance => "Relevance",
            Self::ModifiedDesc => "Modified (new to old)",
            Self::ModifiedAsc => "Modified (old to new)",
            Self::NameAsc => "File name (A to Z)",
            Self::NameDesc => "File name (Z to A)",
            Self::PathAsc => "Path (A to Z)",
            Self::PathDesc => "Path (Z to A)",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectSearchState {
    Idle,
    Loading {
        generation: u64,
        query: String,
    },
    Ready {
        generation: u64,
        query: String,
        response: backend_protocol::ProjectSearchResponse,
    },
    Failed {
        generation: u64,
        query: String,
        error: String,
    },
}

pub fn push_search_history(history: &[String], query: &str) -> Vec<String> {
    let query = query.trim();
    if query.is_empty() {
        return history.to_vec();
    }
    std::iter::once(query.to_string())
        .chain(
            history
                .iter()
                .filter(|entry| entry.as_str() != query)
                .cloned(),
        )
        .take(SEARCH_HISTORY_LIMIT)
        .collect()
}

/// Key of one open file resource. `relative_path` is workspace-relative for
/// files under the scope's root. Absolute files remain read-only unless
/// `workspace_root` explicitly binds them to an attached workspace folder.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileResourceKey {
    pub scope: WorkspaceScope,
    pub relative_path: String,
    pub workspace_root: Option<String>,
}

fn is_host_absolute_path(path: &str) -> bool {
    path.starts_with(['/', '\\'])
        || (path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && path.as_bytes().get(1) == Some(&b':'))
}

impl FileResourceKey {
    pub fn new(scope: WorkspaceScope, relative_path: impl Into<String>) -> Option<Self> {
        let relative_path = normalize_workspace_relative_path(&relative_path.into())?;
        Some(Self {
            scope,
            relative_path,
            workspace_root: None,
        })
    }

    /// Key for a host-absolute path outside every workspace root. The scope's
    /// read endpoints resolve such paths directly; mutating endpoints reject
    /// them, so the resource is read-only.
    pub fn external(scope: WorkspaceScope, absolute_path: impl Into<String>) -> Option<Self> {
        let path = absolute_path.into().trim().to_string();
        if !is_host_absolute_path(&path) || path.chars().any(char::is_control) {
            return None;
        }
        Some(Self {
            scope,
            relative_path: path,
            workspace_root: None,
        })
    }

    pub fn attached(scope: WorkspaceScope, root: &str, absolute_path: &str) -> Option<Self> {
        let root = std::path::Path::new(root);
        let path = std::path::Path::new(absolute_path);
        if !root.is_absolute() || !path.is_absolute() {
            return None;
        }
        let relative = path.strip_prefix(root).ok()?.to_str()?;
        validate_canonical_workspace_relative_path(relative).ok()?;
        Some(Self {
            scope,
            relative_path: absolute_path.into(),
            workspace_root: Some(root.to_str()?.into()),
        })
    }

    pub fn is_external(&self) -> bool {
        is_host_absolute_path(&self.relative_path)
    }

    /// Files under the scope's root are written back to that root: the project
    /// checkout or the run's worktree. An attached root supplies the write scope
    /// for its absolute paths; other external files remain read-only.
    pub fn is_writable(&self) -> bool {
        !self.is_external() || self.workspace_root.is_some()
    }
}

/// The deepest of `roots` that holds the host-absolute `absolute_path`
/// strictly below it. A document served through its root's asset hierarchy
/// resolves relative references (`assets/a.webp`) to its sibling files; the
/// query-addressed file endpoint has no such hierarchy.
pub fn containing_asset_root<'a>(
    absolute_path: &str,
    roots: impl IntoIterator<Item = &'a str>,
) -> Option<&'a str> {
    let path = std::path::Path::new(absolute_path);
    roots
        .into_iter()
        .filter_map(|root| {
            let root_path = std::path::Path::new(root);
            if !root_path.is_absolute() || root_path.parent().is_none() {
                return None;
            }
            let relative = path.strip_prefix(root_path).ok()?.to_str()?;
            let canonical = normalize_workspace_relative_path(relative)?;
            (canonical == relative.replace('\\', "/"))
                .then(|| (root, root_path.components().count()))
        })
        .max_by_key(|(_, depth)| *depth)
        .map(|(root, _)| root)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileDocumentState {
    Loading,
    Ready(backend_protocol::ProjectFile),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileTreeNode {
    pub entry: ProjectEntry,
    pub children: Vec<FileTreeNode>,
    pub hydrated: bool,
    pub loading: bool,
    pub error: Option<String>,
}

impl FileTreeNode {
    fn from_entry(mut entry: ProjectEntry) -> Self {
        let nested = entry.children.take();
        let hydrated = entry.entry_type != "directory" || nested.is_some();
        let children = nested
            .unwrap_or_default()
            .into_iter()
            .map(Self::from_entry)
            .collect::<Vec<_>>();
        let mut node = Self {
            entry,
            children,
            hydrated,
            loading: false,
            error: None,
        };
        node.sort_children();
        node
    }

    pub fn is_directory(&self) -> bool {
        self.entry.entry_type == "directory"
    }

    fn sort_children(&mut self) {
        self.children.sort_by(|left, right| {
            right
                .is_directory()
                .cmp(&left.is_directory())
                .then_with(|| {
                    left.entry
                        .name
                        .to_lowercase()
                        .cmp(&right.entry.name.to_lowercase())
                })
                .then_with(|| left.entry.relative_path.cmp(&right.entry.relative_path))
        });
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceTree {
    pub scope: WorkspaceScope,
    pub roots: Vec<FileTreeNode>,
    pub attached_roots: Vec<FileTreeNode>,
    pub revision: u64,
}

impl WorkspaceTree {
    pub fn new(scope: WorkspaceScope, entries: Vec<ProjectEntry>) -> Self {
        let mut tree = Self {
            scope,
            roots: entries.into_iter().map(FileTreeNode::from_entry).collect(),
            attached_roots: Vec::new(),
            revision: 1,
        };
        sort_nodes(&mut tree.roots);
        tree
    }

    pub fn set_attached_roots(&mut self, roots: &[AttachedWorkspaceRoot]) {
        let mut previous = std::mem::take(&mut self.attached_roots);
        self.attached_roots = roots
            .iter()
            .map(|root| {
                if let Some(index) = previous
                    .iter()
                    .position(|node| node.entry.relative_path == root.absolute_path)
                {
                    return previous.remove(index);
                }
                FileTreeNode::from_entry(ProjectEntry {
                    entry_type: "directory".into(),
                    name: root.label(),
                    display_name: root.label(),
                    relative_path: root.absolute_path.clone(),
                    extension: None,
                    has_children: Some(true),
                    size: None,
                    modified_at: None,
                    created_at: None,
                    children: None,
                })
            })
            .collect();
        self.revision = self.revision.wrapping_add(1);
    }

    /// Replace a directory page while retaining its loaded descendants until
    /// expanded pages have been revalidated against the filesystem.
    pub fn refresh_roots(&mut self, entries: Vec<ProjectEntry>) {
        self.roots = merge_directory_entries(std::mem::take(&mut self.roots), entries);
        for root in &mut self.attached_roots {
            root.hydrated = false;
            root.loading = false;
            root.error = None;
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn unhydrated_expanded_directories(&self, expanded: &HashSet<String>) -> Vec<String> {
        self.visible_rows(expanded)
            .into_iter()
            .filter(|row| row.is_expanded && !row.is_hydrated && !row.is_loading)
            .filter(|row| {
                self.node(&row.relative_path)
                    .is_some_and(|node| node.error.is_none())
            })
            .map(|row| row.relative_path)
            .collect()
    }

    pub fn directory_paths(&self) -> HashSet<String> {
        fn collect(nodes: &[FileTreeNode], paths: &mut HashSet<String>) {
            for node in nodes {
                if node.is_directory() {
                    paths.insert(node.entry.relative_path.clone());
                    collect(&node.children, paths);
                }
            }
        }
        let mut paths = HashSet::new();
        collect(&self.roots, &mut paths);
        paths
    }

    pub fn from_changed_paths(scope: WorkspaceScope, paths: &[String]) -> Self {
        fn insert(entries: &mut Vec<ProjectEntry>, parts: &[&str], parent: &str) {
            let path = join_relative_path(parent, parts[0]);
            let directory = parts.len() > 1;
            let index = entries
                .iter()
                .position(|entry| entry.relative_path == path)
                .unwrap_or_else(|| {
                    entries.push(ProjectEntry {
                        entry_type: if directory { "directory" } else { "file" }.into(),
                        name: parts[0].into(),
                        display_name: parts[0].into(),
                        relative_path: path.clone(),
                        extension: None,
                        has_children: Some(directory),
                        size: None,
                        modified_at: None,
                        created_at: None,
                        children: directory.then(Vec::new),
                    });
                    entries.len() - 1
                });
            if directory {
                insert(
                    entries[index].children.get_or_insert_default(),
                    &parts[1..],
                    &path,
                );
            }
        }
        let mut entries = Vec::new();
        for path in paths {
            if let Some(path) = normalize_workspace_relative_path(path.trim_start_matches('/')) {
                insert(&mut entries, &path.split('/').collect::<Vec<_>>(), "");
            }
        }
        Self::new(scope, entries)
    }

    pub fn mark_loading(&mut self, path: &str) -> bool {
        let Some(node) = find_node_mut(&mut self.roots, path)
            .or_else(|| find_node_mut(&mut self.attached_roots, path))
        else {
            return false;
        };
        node.loading = true;
        node.error = None;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub fn hydrate(&mut self, path: &str, entries: Vec<ProjectEntry>) -> bool {
        let Some(node) = find_node_mut(&mut self.roots, path)
            .or_else(|| find_node_mut(&mut self.attached_roots, path))
        else {
            return false;
        };
        node.children = merge_directory_entries(std::mem::take(&mut node.children), entries);
        node.sort_children();
        node.hydrated = true;
        node.loading = false;
        node.error = None;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub fn fail_hydration(&mut self, path: &str, error: String) -> bool {
        let Some(node) = find_node_mut(&mut self.roots, path)
            .or_else(|| find_node_mut(&mut self.attached_roots, path))
        else {
            return false;
        };
        node.loading = false;
        node.error = Some(error);
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub fn node(&self, path: &str) -> Option<&FileTreeNode> {
        find_node(&self.roots, path).or_else(|| find_node(&self.attached_roots, path))
    }

    pub fn visible_rows(&self, expanded: &HashSet<String>) -> Vec<VisibleFileRow> {
        let mut rows = Vec::new();
        push_visible(&self.roots, expanded, 0, &mut rows);
        push_visible(&self.attached_roots, expanded, 0, &mut rows);
        rows
    }

    /// Resolve an Obsidian-style note link against the hydrated portion of
    /// the tree. The original editor matches by note filename/display name
    /// first, regardless of the current note's directory.
    pub fn markdown_link_path(&self, target: &str) -> Option<String> {
        let clean = target.split(['#', '?']).next()?.trim().replace('\\', "/");
        let file_name = clean.rsplit('/').next()?.trim();
        if file_name.is_empty() {
            return None;
        }
        let stem = file_name.strip_suffix(".md").unwrap_or(file_name);
        let markdown_name = format!("{stem}.md");
        find_markdown_link_node(&self.roots, &markdown_name, stem)
            .map(|node| node.entry.relative_path.clone())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceTreeState {
    NotLoaded,
    Loading,
    Ready(WorkspaceTree),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisibleFileRow {
    pub relative_path: String,
    pub display_name: String,
    pub depth: usize,
    pub is_directory: bool,
    pub is_expanded: bool,
    pub is_hydrated: bool,
    pub is_loading: bool,
    pub has_children: bool,
    pub size: Option<u64>,
    pub modified_at: Option<String>,
    pub created_at: Option<String>,
}

fn merge_directory_entries(
    old: Vec<FileTreeNode>,
    entries: Vec<ProjectEntry>,
) -> Vec<FileTreeNode> {
    let mut old = old
        .into_iter()
        .map(|node| (node.entry.relative_path.clone(), node))
        .collect::<std::collections::HashMap<_, _>>();
    let mut nodes = entries
        .into_iter()
        .map(|entry| {
            let mut next = FileTreeNode::from_entry(entry);
            if next.is_directory() && !next.hydrated {
                if let Some(previous) = old
                    .remove(&next.entry.relative_path)
                    .filter(FileTreeNode::is_directory)
                {
                    next.children = previous.children;
                }
            }
            next
        })
        .collect::<Vec<_>>();
    sort_nodes(&mut nodes);
    nodes
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachedWorkspaceRoot {
    pub absolute_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

impl AttachedWorkspaceRoot {
    pub fn label(&self) -> String {
        self.display_name.clone().unwrap_or_else(|| {
            std::path::Path::new(&self.absolute_path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(&self.absolute_path)
                .into()
        })
    }
}

pub fn attached_roots_storage_key(project: backend_protocol::ProjectId) -> String {
    format!("files-extra-worktrees-{project}")
}

pub fn load_attached_roots(value: Option<&serde_json::Value>) -> Vec<AttachedWorkspaceRoot> {
    let Some(value) =
        value.filter(|value| value.get("version").and_then(serde_json::Value::as_u64) == Some(1))
    else {
        return Vec::new();
    };
    let Some(roots) = value.get("worktrees").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let mut result: Vec<AttachedWorkspaceRoot> = Vec::new();
    for value in roots {
        if let Ok(root) = serde_json::from_value::<AttachedWorkspaceRoot>(value.clone()) {
            if std::path::Path::new(&root.absolute_path).is_absolute()
                && !result
                    .iter()
                    .any(|existing| existing.absolute_path == root.absolute_path)
            {
                result.push(root);
            }
        }
    }
    result
}

pub fn file_tree_session_scope(
    project: Option<WorkspaceScope>,
    run: Option<backend_protocol::RunId>,
    uses_worktree: bool,
    loading: bool,
    previous: Option<WorkspaceScope>,
) -> Option<WorkspaceScope> {
    match run {
        Some(run) if uses_worktree => Some(WorkspaceScope::Run(run)),
        None if loading => previous,
        _ => project,
    }
}

pub fn file_tree_navigation_index(
    current: Option<usize>,
    length: usize,
    key: &str,
) -> Option<usize> {
    if length == 0 {
        return None;
    }
    let index = current.unwrap_or(0).min(length - 1);
    match key {
        "up" | "arrowup" => Some(index.saturating_sub(1)),
        "down" | "arrowdown" => Some(if current.is_none() {
            0
        } else {
            (index + 1).min(length - 1)
        }),
        "home" => Some(0),
        "end" => Some(length - 1),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileTreePointerAction {
    SelectOnly,
    ToggleDirectory,
    OpenFile,
}

pub fn file_tree_pointer_action(
    directory: bool,
    shift: bool,
    alt: bool,
    primary_modifier: bool,
) -> FileTreePointerAction {
    if primary_modifier {
        return if directory {
            FileTreePointerAction::SelectOnly
        } else {
            FileTreePointerAction::OpenFile
        };
    }
    if shift || alt {
        FileTreePointerAction::SelectOnly
    } else if directory {
        FileTreePointerAction::ToggleDirectory
    } else {
        FileTreePointerAction::OpenFile
    }
}

pub fn file_tree_hover_should_expand(
    hovered: Option<&(WorkspaceScope, String, ui_core::host::Tick)>,
    scope: WorkspaceScope,
    path: &str,
    started: ui_core::host::Tick,
    now: ui_core::host::Tick,
    dragging: bool,
) -> bool {
    dragging
        && now.saturating_duration_since(started) >= std::time::Duration::from_millis(600)
        && hovered.is_some_and(|(hover_scope, hover_path, at)| {
            *hover_scope == scope && hover_path == path && *at == started
        })
}

pub fn file_tree_drag_paths(selected: &[String], target: &str) -> Vec<String> {
    if selected.iter().any(|path| path == target) {
        selected.to_vec()
    } else {
        vec![target.to_string()]
    }
}

pub fn file_tree_rename_selection(name: &str, directory: bool) -> std::ops::Range<usize> {
    let end = if directory {
        name.len()
    } else {
        name.rfind('.')
            .filter(|index| *index > 0)
            .unwrap_or(name.len())
    };
    0..end
}

pub fn file_tree_rename_name(old_name: &str, directory: bool, value: &str) -> String {
    let value = value.trim();
    if directory || value.rfind('.').is_some_and(|index| index > 0) {
        return value.into();
    }
    let extension = old_name
        .rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map(|(_, extension)| extension)
        .unwrap_or("md");
    format!("{value}.{extension}")
}

pub fn file_tree_selection_labels(locale: ui_core::i18n::Locale, count: usize) -> (String, String) {
    use ui_core::i18n::TranslationKey as T;
    let keys = if count == 1 {
        (T::MoveSingleItemMenu, T::DeleteButton)
    } else {
        (T::MoveItemsMenu, T::FileTreeDeleteMany)
    };
    (
        locale
            .original_text(keys.0)
            .replace("{count}", &count.to_string()),
        locale
            .original_text(keys.1)
            .replace("{count}", &count.to_string()),
    )
}

pub fn file_tree_tooltip(row: &VisibleFileRow, locale: ui_core::i18n::Locale, now: i64) -> String {
    use ui_core::i18n::{format_relative_time, RelativeTimeStyle, TranslationKey as T};
    let mut lines = vec![row.display_name.clone()];
    if let Some(size) = row.size {
        lines.push(if size < 1024 {
            format!("{size} B")
        } else if size < 1024 * 1024 {
            format!("{:.1} KB", size as f64 / 1024.0)
        } else {
            format!("{:.1} MB", size as f64 / (1024.0 * 1024.0))
        });
    }
    for (value, key) in [
        (&row.modified_at, T::FileTooltipModifiedAt),
        (&row.created_at, T::FileTooltipCreatedAt),
    ] {
        if let Some(value) = value {
            let timestamp = chrono::DateTime::parse_from_rfc3339(value).ok();
            let datetime = timestamp
                .map(|timestamp| {
                    timestamp
                        .with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M:%S")
                        .to_string()
                })
                .unwrap_or_else(|| value.clone());
            let relative = timestamp
                .map(|timestamp| {
                    format_relative_time(
                        locale,
                        now,
                        timestamp.timestamp_millis(),
                        RelativeTimeStyle::Long,
                    )
                })
                .unwrap_or_default();
            lines.push(
                locale
                    .original_text(key)
                    .replace("{datetime}", &datetime)
                    .replace("{relative}", &relative),
            );
        }
    }
    lines.join("\n")
}

fn sort_nodes(nodes: &mut [FileTreeNode]) {
    nodes.sort_by(|left, right| {
        right
            .is_directory()
            .cmp(&left.is_directory())
            .then_with(|| {
                left.entry
                    .name
                    .to_lowercase()
                    .cmp(&right.entry.name.to_lowercase())
            })
            .then_with(|| left.entry.relative_path.cmp(&right.entry.relative_path))
    });
}

fn find_node<'a>(nodes: &'a [FileTreeNode], path: &str) -> Option<&'a FileTreeNode> {
    for node in nodes {
        if node.entry.relative_path == path {
            return Some(node);
        }
        if let Some(found) = find_node(&node.children, path) {
            return Some(found);
        }
    }
    None
}

fn find_node_mut<'a>(nodes: &'a mut [FileTreeNode], path: &str) -> Option<&'a mut FileTreeNode> {
    for node in nodes {
        if node.entry.relative_path == path {
            return Some(node);
        }
        if let Some(found) = find_node_mut(&mut node.children, path) {
            return Some(found);
        }
    }
    None
}

fn find_markdown_link_node<'a>(
    nodes: &'a [FileTreeNode],
    markdown_name: &str,
    display_name: &str,
) -> Option<&'a FileTreeNode> {
    use unicode_normalization::UnicodeNormalization as _;
    let key = |name: &str| name.nfc().collect::<String>().to_lowercase();
    for node in nodes {
        if !node.is_directory()
            && (key(&node.entry.name) == key(markdown_name)
                || key(&node.entry.display_name) == key(display_name))
        {
            return Some(node);
        }
        if let Some(found) = find_markdown_link_node(&node.children, markdown_name, display_name) {
            return Some(found);
        }
    }
    None
}

fn push_visible(
    nodes: &[FileTreeNode],
    expanded: &HashSet<String>,
    depth: usize,
    rows: &mut Vec<VisibleFileRow>,
) {
    for node in nodes {
        let is_directory = node.is_directory();
        let is_expanded = is_directory && expanded.contains(&node.entry.relative_path);
        rows.push(VisibleFileRow {
            relative_path: node.entry.relative_path.clone(),
            display_name: node.entry.name.clone(),
            depth,
            is_directory,
            is_expanded,
            is_hydrated: node.hydrated,
            is_loading: node.loading,
            has_children: node.entry.has_children.unwrap_or(!node.children.is_empty()),
            size: node.entry.size,
            modified_at: node.entry.modified_at.clone(),
            created_at: node.entry.created_at.clone(),
        });
        if is_expanded {
            push_visible(&node.children, expanded, depth + 1, rows);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_click_opens_files_and_modifier_selection_does_not_toggle_folders() {
        use FileTreePointerAction::*;
        assert_eq!(
            file_tree_pointer_action(false, false, false, false),
            OpenFile
        );
        assert_eq!(
            file_tree_pointer_action(false, false, false, true),
            OpenFile
        );
        assert_eq!(file_tree_pointer_action(false, false, true, true), OpenFile);
        assert_eq!(
            file_tree_pointer_action(true, false, false, true),
            SelectOnly
        );
        assert_eq!(
            file_tree_pointer_action(false, false, true, false),
            SelectOnly
        );
        assert_eq!(
            file_tree_pointer_action(true, true, false, false),
            SelectOnly
        );
        assert_eq!(
            file_tree_pointer_action(true, false, false, false),
            ToggleDirectory
        );
    }

    #[test]
    fn drag_hover_requires_six_hundred_milliseconds_and_the_same_active_target() {
        let scope =
            WorkspaceScope::Project(backend_protocol::ProjectId::from_uuid(uuid::Uuid::nil()));
        let started = ui_core::host::Tick(1_000_000);
        let target = (scope, "folder".into(), started);
        let before = started.saturating_add(std::time::Duration::from_millis(599));
        let due = started.saturating_add(std::time::Duration::from_millis(600));
        assert!(!file_tree_hover_should_expand(
            Some(&target),
            scope,
            "folder",
            started,
            before,
            true
        ));
        assert!(file_tree_hover_should_expand(
            Some(&target),
            scope,
            "folder",
            started,
            due,
            true
        ));
        assert!(!file_tree_hover_should_expand(
            Some(&target),
            scope,
            "other",
            started,
            due,
            true
        ));
        assert!(!file_tree_hover_should_expand(
            Some(&target),
            scope,
            "folder",
            started,
            due,
            false
        ));
        assert!(!file_tree_hover_should_expand(
            None, scope, "folder", started, due, true
        ));
    }

    #[test]
    fn unresolved_session_scope_never_flashes_the_project_tree() {
        let project = Some(WorkspaceScope::Project(
            backend_protocol::ProjectId::from_uuid(uuid::Uuid::nil()),
        ));
        let run = backend_protocol::RunId::from_uuid(uuid::Uuid::from_u128(2));
        let previous = Some(WorkspaceScope::Run(run));
        assert_eq!(
            file_tree_session_scope(project, None, true, true, previous),
            previous
        );
        assert_eq!(
            file_tree_session_scope(project, None, true, true, None),
            None
        );
        assert_eq!(
            file_tree_session_scope(project, None, true, false, previous),
            project
        );
        assert_eq!(
            file_tree_session_scope(project, Some(run), true, false, project),
            previous
        );
        assert_eq!(
            file_tree_session_scope(project, Some(run), false, false, previous),
            project
        );
    }

    #[test]
    fn keyboard_navigation_moves_one_row_and_handles_absent_focus() {
        assert_eq!(file_tree_navigation_index(None, 3, "down"), Some(0));
        assert_eq!(file_tree_navigation_index(Some(0), 3, "down"), Some(1));
        assert_eq!(file_tree_navigation_index(Some(2), 3, "down"), Some(2));
        assert_eq!(file_tree_navigation_index(Some(2), 3, "up"), Some(1));
        assert_eq!(file_tree_navigation_index(Some(1), 3, "home"), Some(0));
        assert_eq!(file_tree_navigation_index(None, 0, "down"), None);
    }

    #[test]
    fn tooltips_include_both_dates_and_localized_relative_times() {
        let scope =
            WorkspaceScope::Project(backend_protocol::ProjectId::from_uuid(uuid::Uuid::nil()));
        let mut file = entry("note.md", false, None);
        file.modified_at = Some("2026-11-08T10:00:00Z".into());
        file.created_at = Some("2026-11-07T12:00:00Z".into());
        let tree = WorkspaceTree::new(scope, vec![file]);
        let row = &tree.visible_rows(&HashSet::new())[0];
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-08T12:00:00Z")
            .unwrap()
            .timestamp_millis();
        let tooltip = file_tree_tooltip(row, ui_core::i18n::Locale::En, now);
        assert!(tooltip.contains("note.md"));
        let modified = chrono::DateTime::parse_from_rfc3339("2026-11-08T10:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        assert!(tooltip.contains(&format!("Modified at {modified}, 2 hours ago")));
        assert!(tooltip.contains("Created at ") && tooltip.contains(", 1 day ago"));
        assert!(file_tree_tooltip(row, ui_core::i18n::Locale::Ja, now).contains("2時間前"));
    }

    #[test]
    fn attached_roots_load_shared_state_and_scope_writes_to_the_root() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("extra");
        let root = root.to_str().unwrap();
        let note = format!("{root}/note.md");
        let roots = load_attached_roots(Some(&serde_json::json!({"version": 1, "worktrees": [
            {"absolutePath": root, "displayName": "Extra"}, {"absolutePath": "relative"}, {"absolutePath": root}
        ]})));
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0].label(), "Extra");
        let scope =
            WorkspaceScope::Project(backend_protocol::ProjectId::from_uuid(uuid::Uuid::nil()));
        assert!(FileResourceKey::attached(scope, root, &note)
            .unwrap()
            .is_writable());
        for path in [
            format!("{root}-sibling/note.md"),
            format!("{root}/../escape.md"),
        ] {
            assert!(FileResourceKey::attached(scope, root, &path).is_none());
        }
        let mut tree = WorkspaceTree::new(scope, vec![]);
        tree.set_attached_roots(&roots);
        assert!(tree.node(root).is_some());
        tree.hydrate(root, vec![entry(&note, false, None)]);
        tree.refresh_roots(vec![]);
        assert!(tree.node(&note).is_some());
        tree.set_attached_roots(&[]);
        assert!(tree.node(root).is_none());
    }

    #[test]
    fn changed_tree_is_nested_deduplicated_and_fully_hydrated() {
        let scope = WorkspaceScope::Run(backend_protocol::RunId::from_uuid(uuid::Uuid::nil()));
        let tree = WorkspaceTree::from_changed_paths(
            scope,
            &[
                "src/a.rs".into(),
                "README.md".into(),
                "src/a.rs".into(),
                "src/nested/b.rs".into(),
            ],
        );
        let expanded = tree.directory_paths();
        assert_eq!(expanded.len(), 2);
        let rows = tree.visible_rows(&expanded);
        assert_eq!(
            rows.iter()
                .map(|row| row.relative_path.as_str())
                .collect::<Vec<_>>(),
            [
                "src",
                "src/nested",
                "src/nested/b.rs",
                "src/a.rs",
                "README.md"
            ]
        );
        assert!(rows.iter().all(|row| row.is_hydrated));
    }

    #[test]
    fn dragging_a_selected_row_preserves_all_selected_references() {
        let selected = vec!["a.md".into(), "folder".into(), "folder/b.md".into()];
        assert_eq!(file_tree_drag_paths(&selected, "a.md"), selected);
        assert_eq!(file_tree_drag_paths(&selected, "other.md"), ["other.md"]);
    }

    #[test]
    fn renaming_preserves_the_file_extension_and_selects_the_stem() {
        assert_eq!(
            file_tree_rename_name("note.md", false, "renamed"),
            "renamed.md"
        );
        assert_eq!(
            file_tree_rename_name("note.md", false, "renamed.md"),
            "renamed.md"
        );
        assert_eq!(
            file_tree_rename_name("note.md", false, "renamed.txt"),
            "renamed.txt"
        );
        assert_eq!(file_tree_rename_name("folder", true, "renamed"), "renamed");
        assert_eq!(
            file_tree_rename_selection("日本語.md", false),
            0.."日本語".len()
        );
        assert_eq!(file_tree_rename_selection("folder", true), 0..6);
    }

    #[test]
    fn refreshing_a_page_retains_loaded_children_but_removes_deleted_nodes() {
        let scope =
            WorkspaceScope::Project(backend_protocol::ProjectId::from_uuid(uuid::Uuid::nil()));
        let directory = entry("src", true, None);
        let mut tree = WorkspaceTree::new(
            scope,
            vec![directory.clone(), entry("gone.md", false, None)],
        );
        tree.hydrate("src", vec![entry("src/note.md", false, None)]);
        tree.refresh_roots(vec![directory]);
        assert!(tree.node("src/note.md").is_some());
        assert!(tree.node("gone.md").is_none());
        let expanded = HashSet::from(["src".to_string(), "src/nested".to_string()]);
        tree.hydrate("src", vec![entry("src/nested", true, None)]);
        assert_eq!(
            tree.unhydrated_expanded_directories(&expanded),
            vec!["src/nested"]
        );
        tree.mark_loading("src/nested");
        assert!(tree.unhydrated_expanded_directories(&expanded).is_empty());
    }

    #[test]
    fn tree_rows_sort_and_show_real_names_including_extensions() {
        let scope =
            WorkspaceScope::Project(backend_protocol::ProjectId::from_uuid(uuid::Uuid::nil()));
        let mut note = entry("a.md", false, None);
        note.display_name = "z".into();
        let tree = WorkspaceTree::new(scope, vec![entry("b.md", false, None), note]);
        assert_eq!(
            tree.visible_rows(&HashSet::new())
                .iter()
                .map(|row| row.display_name.as_str())
                .collect::<Vec<_>>(),
            ["a.md", "b.md"]
        );
    }

    #[test]
    fn file_tree_multi_selection_matches_visible_and_context_rules() {
        let visible = vec![
            "a.md".into(),
            "b.md".into(),
            "folder".into(),
            "folder/c.md".into(),
        ];
        assert_eq!(
            visible_file_range_paths(&visible, Some("a.md"), "folder"),
            vec!["a.md", "b.md", "folder"]
        );
        assert_eq!(
            visible_file_range_paths(&visible, Some("hidden.md"), "b.md"),
            vec!["b.md"]
        );
        assert_eq!(
            normalize_file_operation_paths(&[
                "folder/c.md".into(),
                "folder".into(),
                "other.md".into(),
                "folder".into(),
            ]),
            vec!["folder", "other.md"]
        );
        assert_eq!(
            context_file_selection_paths(&["a.md".into(), "b.md".into()], "b.md"),
            vec!["a.md", "b.md"]
        );
        assert_eq!(
            context_file_selection_paths(&["a.md".into(), "b.md".into()], "c.md"),
            vec!["c.md"]
        );
    }

    #[test]
    fn scoped_resource_paths_normalize_lexically_without_escaping_root() {
        assert_eq!(
            normalize_workspace_relative_path(r"notes\.\daily\..\today.md"),
            Some("notes/today.md".into())
        );
        for unsafe_path in [
            "../secret",
            "notes/../../secret",
            "/etc/passwd",
            r"C:\Users\secret",
            r"\\server\share\secret",
            "notes/\0secret",
        ] {
            assert_eq!(
                normalize_workspace_relative_path(unsafe_path),
                None,
                "{unsafe_path}"
            );
        }
        assert!(validate_canonical_workspace_relative_path("notes/today.md").is_ok());
        assert!(validate_canonical_workspace_relative_path("notes/../secret").is_err());
        assert!(FileResourceKey::new(
            WorkspaceScope::Project(backend_protocol::ProjectId::from_uuid(uuid::Uuid::new_v4())),
            "../secret"
        )
        .is_none());
    }

    #[test]
    fn external_resource_accepts_only_absolute_paths_and_is_read_only() {
        let scope =
            WorkspaceScope::Project(backend_protocol::ProjectId::from_uuid(uuid::Uuid::new_v4()));

        let external = FileResourceKey::external(scope, "/outside/docs/report.html").unwrap();
        assert_eq!(external.relative_path, "/outside/docs/report.html");
        assert!(external.is_external());
        assert!(!external.is_writable());

        let relative = FileResourceKey::new(scope, "docs/report.html").unwrap();
        assert!(!relative.is_external());
        assert!(relative.is_writable());

        let worktree =
            WorkspaceScope::Run(backend_protocol::RunId::from_uuid(uuid::Uuid::new_v4()));
        assert!(FileResourceKey::new(worktree, "docs/a.md")
            .unwrap()
            .is_writable());

        assert!(FileResourceKey::external(scope, "docs/report.html").is_none());
        assert!(FileResourceKey::external(scope, "/outside/\0secret").is_none());
        assert!(FileResourceKey::external(scope, r"C:\outside\report.html").is_some());
    }

    #[test]
    fn external_file_is_served_under_the_deepest_root_containing_it() {
        let roots = ["/work/notes", "/work/notes/skills", "/work/app", "/"];
        assert_eq!(
            containing_asset_root("/work/notes/deck/index.html", roots),
            Some("/work/notes")
        );
        assert_eq!(
            containing_asset_root("/work/notes/skills/a/index.html", roots),
            Some("/work/notes/skills")
        );
        // Prefixes match whole components only, never a sibling directory.
        assert_eq!(
            containing_asset_root("/work/notes-old/index.html", roots),
            None
        );
        // A root is a directory: the file must lie strictly below it, and the
        // filesystem root never serves as one.
        assert_eq!(containing_asset_root("/work/app", roots), None);
        assert_eq!(containing_asset_root("/outside/index.html", roots), None);
        assert_eq!(
            containing_asset_root("/work/notes/../secret/index.html", roots),
            None
        );
        assert_eq!(
            containing_asset_root("/work/notes/index.html", ["", "work/notes"]),
            None
        );
    }

    fn entry(path: &str, directory: bool, children: Option<Vec<ProjectEntry>>) -> ProjectEntry {
        let name = path.rsplit('/').next().unwrap_or(path).to_string();
        ProjectEntry {
            entry_type: if directory { "directory" } else { "file" }.into(),
            display_name: name.clone(),
            name,
            relative_path: path.into(),
            extension: None,
            has_children: directory.then_some(true),
            size: None,
            modified_at: None,
            created_at: None,
            children,
        }
    }

    #[test]
    fn directories_sort_first_and_lazy_hydration_preserves_stable_paths() {
        let scope = WorkspaceScope::Project(backend_protocol::ProjectId::from_uuid(
            uuid::Uuid::from_u128(1),
        ));
        let mut tree = WorkspaceTree::new(
            scope,
            vec![entry("z.txt", false, None), entry("src", true, None)],
        );
        assert_eq!(tree.roots[0].entry.relative_path, "src");
        assert!(!tree.roots[0].hydrated);
        assert!(tree.mark_loading("src"));
        assert!(tree.hydrate(
            "src",
            vec![
                entry("src/z.rs", false, None),
                entry("src/a.rs", false, None)
            ]
        ));
        assert_eq!(tree.roots[0].children[0].entry.relative_path, "src/a.rs");
        assert!(tree.roots[0].hydrated);
    }

    #[test]
    fn visible_projection_only_descends_into_expanded_ancestors() {
        let scope =
            WorkspaceScope::Run(backend_protocol::RunId::from_uuid(uuid::Uuid::from_u128(2)));
        let tree = WorkspaceTree::new(
            scope,
            vec![entry(
                "src",
                true,
                Some(vec![entry("src/main.rs", false, None)]),
            )],
        );
        assert_eq!(tree.visible_rows(&HashSet::new()).len(), 1);
        let expanded = HashSet::from(["src".to_string()]);
        let rows = tree.visible_rows(&expanded);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].depth, 1);
        assert_eq!(rows[1].relative_path, "src/main.rs");
    }

    #[test]
    fn markdown_links_match_hydrated_notes_by_filename_or_display_name() {
        let scope = WorkspaceScope::Project(backend_protocol::ProjectId::from_uuid(
            uuid::Uuid::from_u128(12),
        ));
        let tree = WorkspaceTree::new(
            scope,
            vec![entry(
                "notes",
                true,
                Some(vec![entry("notes/Design.md", false, None)]),
            )],
        );
        assert_eq!(
            tree.markdown_link_path("Design#decisions"),
            Some("notes/Design.md".into())
        );
        assert_eq!(
            tree.markdown_link_path("elsewhere/Design.md"),
            Some("notes/Design.md".into())
        );
        assert_eq!(tree.markdown_link_path("Missing"), None);
        assert_eq!(tree.markdown_link_path("#section"), None);
    }

    #[test]
    fn search_history_is_trimmed_deduplicated_and_capped_at_ten() {
        let history = (0..10).map(|index| format!("q{index}")).collect::<Vec<_>>();
        assert_eq!(push_search_history(&history, " q3 ")[0], "q3");
        let next = push_search_history(&history, "fresh");
        assert_eq!(next.len(), 10);
        assert_eq!(next[0], "fresh");
        assert!(!next.contains(&"q9".to_string()));
    }

    #[test]
    fn create_duplicate_and_initial_content_match_the_original_file_store() {
        assert_eq!(
            default_new_entry_name(
                ["New file.md", "New file 2.md"],
                Some(NewFileKind::Markdown)
            ),
            "New file 3.md"
        );
        assert_eq!(default_new_entry_name(["New folder"], None), "New folder 2");
        assert_eq!(
            duplicate_entry_path("notes/a.md", &["a.md".into(), "a copy.md".into()], true),
            "notes/a copy 2.md"
        );
        assert!(initial_file_content(NewFileKind::Excalidraw, "").contains("\"source\": \"chro\""));
        assert!(initial_file_content(NewFileKind::Cbase, "/notes/")
            .contains("include: [\"notes/**/*.md\"]"));
        assert_eq!(
            validate_workspace_entry_name(" ../bad "),
            Err("Name cannot contain path separators")
        );
        assert_eq!(validate_workspace_entry_name(" note "), Ok("note"));
    }

    #[test]
    fn internal_drop_plans_moves_and_rejects_self_descendants_and_collisions() {
        assert_eq!(
            ancestor_relative_paths("/src/components/button.rs"),
            vec!["src", "src/components"]
        );
        assert_eq!(
            plan_internal_file_drop(
                "src/a.md",
                false,
                "notes",
                true,
                &[],
                InternalFileDropMode::Move
            ),
            Ok(Some("notes/a.md".into()))
        );
        assert_eq!(
            plan_internal_file_drop(
                "src/a.md",
                false,
                "src/b.md",
                false,
                &["b.md".into()],
                InternalFileDropMode::Move
            ),
            Ok(None)
        );
        assert_eq!(
            plan_internal_file_drop(
                "src",
                true,
                "src/nested",
                true,
                &[],
                InternalFileDropMode::Move
            ),
            Err("A folder cannot be moved into itself")
        );
        assert_eq!(
            plan_internal_file_drop(
                "src/a.md",
                false,
                "notes",
                true,
                &["a.md".into()],
                InternalFileDropMode::Move
            ),
            Err("A file with that name already exists in the target folder")
        );
        assert_eq!(
            plan_internal_file_drop(
                "src/a.md",
                false,
                "src",
                true,
                &["a.md".into(), "a copy.md".into()],
                InternalFileDropMode::Copy
            ),
            Ok(Some("src/a copy 2.md".into()))
        );
    }

    #[test]
    fn external_drop_names_follow_browser_store_collision_rules() {
        let mut occupied = HashSet::from(["note.md".into(), "note (1).md".into()]);
        assert_eq!(
            unique_external_file_name("note.md", &mut occupied),
            "note (2).md"
        );
        assert_eq!(unique_external_file_name("README", &mut occupied), "README");
        assert!(external_file_is_text(
            std::path::Path::new("note.md"),
            b"hello"
        ));
        assert!(!external_file_is_text(
            std::path::Path::new("image.png"),
            &[0, 159, 146]
        ));
    }
}

/// Positive literal terms used to highlight file-name search hits.
pub fn search_name_needles(query: &str) -> Vec<String> {
    let mut quoted = Vec::new();
    let mut rest = String::new();
    let mut remaining = query;
    while let Some(ch) = remaining.chars().next() {
        remaining = &remaining[ch.len_utf8()..];
        if ch == '"' || ch == '/' {
            if let Some(end) = remaining.find(ch) {
                if ch == '"' && end > 0 {
                    quoted.push(remaining[..end].to_lowercase());
                }
                remaining = &remaining[end + ch.len_utf8()..];
                rest.push(' ');
                continue;
            }
        }
        rest.push(ch);
    }
    for raw in rest.split_whitespace() {
        if raw == "OR" || raw.starts_with('-') {
            continue;
        }
        let mut token = raw.trim_start_matches('(').trim_end_matches(')');
        if let Some((field, value)) = token.split_once(':') {
            if [
                "file",
                "path",
                "content",
                "tag",
                "line",
                "section",
                "block",
                "task",
                "task-todo",
                "task-done",
                "match-case",
                "ignore-case",
            ]
            .contains(&field)
            {
                token = value.trim_start_matches('#');
            }
        }
        if !token.is_empty() {
            quoted.push(token.to_lowercase());
        }
    }
    quoted
}

pub fn search_name_ranges(text: &str, needles: &[String]) -> Vec<[u32; 2]> {
    let hay = text.to_lowercase();
    if hay.len() != text.len() {
        return Vec::new();
    }
    let mut ranges = needles
        .iter()
        .filter(|needle| !needle.is_empty())
        .flat_map(|needle| {
            hay.match_indices(needle)
                .map(move |(start, _)| [start as u32, (start + needle.len()) as u32])
        })
        .collect::<Vec<_>>();
    ranges.sort_by_key(|range| range[0]);
    let mut merged: Vec<[u32; 2]> = Vec::new();
    for range in ranges {
        if let Some(last) = merged.last_mut().filter(|last| range[0] <= last[1]) {
            last[1] = last[1].max(range[1]);
        } else {
            merged.push(range);
        }
    }
    merged
        .into_iter()
        .map(|[start, end]| {
            [
                text[..start as usize].encode_utf16().count() as u32,
                text[..end as usize].encode_utf16().count() as u32,
            ]
        })
        .collect()
}

#[cfg(test)]
mod name_search_tests {
    use super::*;
    #[test]
    fn literals_include_phrases_and_fields_but_exclude_negation_and_regex() {
        let needles =
            search_name_needles("file:Report OR tag:#rust -old /pattern/ \"日本語 notes\"");
        assert_eq!(needles, ["日本語 notes", "report", "rust"]);
        assert_eq!(search_name_needles("path:src/foo"), ["src/foo"]);
        assert_eq!(
            search_name_ranges("Report-rust.md", &needles),
            [[0, 6], [7, 11]]
        );
        assert_eq!(search_name_ranges("日本語.md", &["本語".into()]), [[1, 3]]);
        assert_eq!(
            search_name_ranges("aaaa", &["aa".into(), "aaa".into()]),
            [[0, 4]]
        );
    }
    #[test]
    fn file_tree_selection_actions_include_the_count_in_both_locales() {
        use ui_core::i18n::Locale;
        let (move_label, delete_label) =
            crate::files_state::file_tree_selection_labels(Locale::Ja, 3);
        assert_eq!(move_label, "3件を移動…");
        assert_eq!(delete_label, "3件を削除");
        let (move_label, delete_label) =
            crate::files_state::file_tree_selection_labels(Locale::En, 3);
        assert_eq!(move_label, "Move 3 items to…");
        assert_eq!(delete_label, "Delete 3 items");
    }
}
