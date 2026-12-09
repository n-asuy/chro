//! Files and Search of the right dock (SwiftUI app: ChroServices
//! `FilesService`, ChroDomain `FileTree`, `FileNaming`, `FileSearchInput`).
//!
//! Reads: `…/entries`, `/rpc/projects/:project_id/search`, the run's diff
//! stream (stats only) and the repo events. Writes (project scope only, as on
//! the desktop): `PUT …/file`, `POST …/directory`, `…/rename`, `…/copy`,
//! `DELETE …/file`.
use super::checkout::{CheckoutScope, PanelCalls};
use super::Client;
use crate::api::ApiError;
use mobile_link::client::HttpMethod;
use serde_json::{json, Value};
use server_contract::operator::ErrorCode;
use server_contract::{ProjectEntriesEnvelope, ProjectEntry, ProjectSearchResponse};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};
use tokio::sync::mpsc;

/// One file or folder of a checkout, by root-relative path.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileTreeEntry {
    pub path: String,
    pub is_directory: bool,
}

impl FileTreeEntry {
    pub fn new(path: impl Into<String>, is_directory: bool) -> Self {
        Self {
            path: path.into(),
            is_directory,
        }
    }

    pub fn name(&self) -> &str {
        file_name(&self.path)
    }
}

/// The last segment of a path.
pub fn file_name(path: &str) -> &str {
    path.rsplit('/').find(|s| !s.is_empty()).unwrap_or(path)
}

/// The containing folder, `""` at the root.
pub fn parent(path: &str) -> &str {
    path.rfind('/').map_or("", |slash| &path[..slash])
}

/// Every containing folder, outermost first.
pub fn ancestors(path: &str) -> Vec<String> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    (1..segments.len())
        .map(|n| segments[..n].join("/"))
        .collect()
}

/// Case-insensitive order with numbers compared by value, as Foundation's
/// localized standard compare orders file names.
pub fn natural_order(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let mut left = String::new();
                while let Some(c) = x.peek().copied().filter(char::is_ascii_digit) {
                    left.push(c);
                    x.next();
                }
                let mut right = String::new();
                while let Some(d) = y.peek().copied().filter(char::is_ascii_digit) {
                    right.push(d);
                    y.next();
                }
                let (l, r) = (left.trim_start_matches('0'), right.trim_start_matches('0'));
                let order = l.len().cmp(&r.len()).then_with(|| l.cmp(r));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(c), Some(d)) => {
                let order = c.to_lowercase().cmp(d.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                x.next();
                y.next();
            }
        }
    }
}

/// Folders before files, then by path.
fn tree_order(a: &FileTreeEntry, b: &FileTreeEntry) -> Ordering {
    b.is_directory
        .cmp(&a.is_directory)
        .then_with(|| natural_order(&a.path, &b.path))
}

/// The dock's file tree (files/components/file-tree): folders before files,
/// then by name, children under expanded folders.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileTree {
    pub entries: Vec<FileTreeEntry>,
}

/// One visible row of the tree; depth 1 is the root's children.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeRow {
    pub entry: FileTreeEntry,
    pub depth: usize,
    pub is_expanded: bool,
}

impl FileTree {
    pub fn new(entries: Vec<FileTreeEntry>) -> Self {
        Self { entries }
    }

    /// Only what a run changed, with the folders those paths need
    /// (lib/changed-files-tree.ts).
    pub fn changed(paths: &[String]) -> Self {
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        for raw in paths {
            let path = raw.replace('\\', "/").trim_start_matches('/').to_owned();
            if path.is_empty() || seen.contains(&path) {
                continue;
            }
            for folder in ancestors(&path) {
                if seen.insert(folder.clone()) {
                    entries.push(FileTreeEntry::new(folder, true));
                }
            }
            seen.insert(path.clone());
            entries.push(FileTreeEntry::new(path, false));
        }
        Self { entries }
    }

    pub fn directories(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter(|e| e.is_directory)
            .map(|e| e.path.clone())
            .collect()
    }

    pub fn rows(&self, is_expanded: impl Fn(&str) -> bool) -> Vec<TreeRow> {
        let mut children: HashMap<&str, Vec<&FileTreeEntry>> = HashMap::new();
        for entry in &self.entries {
            children.entry(parent(&entry.path)).or_default().push(entry);
        }
        for list in children.values_mut() {
            list.sort_by(|a, b| tree_order(a, b));
        }
        let mut rows = Vec::new();
        fn walk(
            folder: &str,
            depth: usize,
            children: &HashMap<&str, Vec<&FileTreeEntry>>,
            is_expanded: &dyn Fn(&str) -> bool,
            rows: &mut Vec<TreeRow>,
        ) {
            for entry in children.get(folder).into_iter().flatten() {
                let open = entry.is_directory && is_expanded(&entry.path);
                rows.push(TreeRow {
                    entry: (*entry).clone(),
                    depth,
                    is_expanded: open,
                });
                if open {
                    walk(&entry.path, depth + 1, children, is_expanded, rows);
                }
            }
        }
        walk("", 1, &children, &is_expanded, &mut rows);
        rows
    }
}

/// What "New file" creates (files/types/file-tree.ts `NewFileKind`), plus a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewEntryKind {
    Markdown,
    Drawing,
    Database,
    Folder,
}

impl NewEntryKind {
    /// The kinds the New file sheet lists, in order.
    pub const FILE_KINDS: [Self; 3] = [Self::Markdown, Self::Drawing, Self::Database];

    pub fn label(self) -> &'static str {
        match self {
            Self::Markdown => "Markdown",
            Self::Drawing => "Excalidraw",
            Self::Database => "Database",
            Self::Folder => "New folder",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Markdown => "file-text",
            Self::Drawing => "pen-line",
            Self::Database => "database",
            Self::Folder => "folder-plus",
        }
    }

    fn base_name(self) -> &'static str {
        match self {
            Self::Markdown => "New file",
            Self::Drawing => "New drawing",
            Self::Database => "New database",
            Self::Folder => "New folder",
        }
    }

    fn extension(self) -> Option<&'static str> {
        match self {
            Self::Markdown => Some("md"),
            Self::Drawing => Some("excalidraw"),
            Self::Database => Some("cbase"),
            Self::Folder => None,
        }
    }
}

/// Naming rules of the tree's create, duplicate, rename, move and delete
/// (file-tree.tsx, files-store.ts, tree-context-menu.tsx).
pub mod naming {
    use super::*;

    pub const PROJECT_ROOT_LABEL: &str = "Project root";

    /// `New file.md`, then `New file 2.md`, … the first name free among the siblings.
    pub fn new_entry_name(kind: NewEntryKind, siblings: &[&str]) -> String {
        let taken: HashSet<&str> = siblings.iter().copied().collect();
        (1..)
            .map(|counter| {
                let display = if counter == 1 {
                    kind.base_name().to_owned()
                } else {
                    format!("{} {counter}", kind.base_name())
                };
                match kind.extension() {
                    Some(ext) => format!("{display}.{ext}"),
                    None => display,
                }
            })
            .find(|name| !taken.contains(name.as_str()))
            .expect("some counter is free")
    }

    /// The content a new file starts with (`getInitialContent`).
    pub fn initial_content(kind: NewEntryKind, directory: &str) -> String {
        match kind {
            NewEntryKind::Markdown | NewEntryKind::Folder => String::new(),
            NewEntryKind::Drawing => [
                "{",
                "  \"type\": \"excalidraw\",",
                "  \"version\": 2,",
                "  \"source\": \"chro\",",
                "  \"elements\": [],",
                "  \"appState\": {",
                "    \"viewBackgroundColor\": \"#ffffff\",",
                "    \"gridSize\": null",
                "  },",
                "  \"files\": {},",
                "  \"fileRefs\": {}",
                "}",
            ]
            .join("\n"),
            NewEntryKind::Database => {
                let folder = directory.trim_matches('/');
                let include = if folder.is_empty() {
                    "**/*.md".to_owned()
                } else {
                    format!("{folder}/**/*.md")
                };
                [
                    "version: 1".to_owned(),
                    "name: \"Untitled\"".into(),
                    "dataset:".into(),
                    format!("  include: [\"{include}\"]"),
                    "properties:".into(),
                    "  title:".into(),
                    "    key: \"title\"".into(),
                    "    type: \"text\"".into(),
                    "views:".into(),
                    "  - id: default".into(),
                    "    name: \"All\"".into(),
                    "    type: \"table\"".into(),
                    "    default: true".into(),
                ]
                .join("\n")
                    + "\n"
            }
        }
    }

    /// `name copy.ext`, then `name copy 2.ext`, … (a leading dot is part of the name).
    pub fn duplicate_name(name: &str, is_directory: bool, siblings: &[&str]) -> String {
        let (base, ext) = match name.rfind('.') {
            Some(dot) if !is_directory && dot > 0 => (&name[..dot], &name[dot..]),
            _ => (name, ""),
        };
        let taken: HashSet<&str> = siblings.iter().copied().collect();
        let mut candidate = format!("{base} copy{ext}");
        let mut counter = 2;
        while taken.contains(candidate.as_str()) {
            candidate = format!("{base} copy {counter}{ext}");
            counter += 1;
        }
        candidate
    }

    /// The renamed path, or `None` when the inline rename should just close
    /// (empty, unchanged, containing `/`, or taken).
    pub fn rename_target(path: &str, typed: &str, existing: &HashSet<String>) -> Option<String> {
        let name = typed.trim();
        if name.is_empty() || name == file_name(path) || name.contains('/') {
            return None;
        }
        let folder = parent(path);
        let target = if folder.is_empty() {
            name.to_owned()
        } else {
            format!("{folder}/{name}")
        };
        (!existing.contains(&target)).then_some(target)
    }

    /// The part of the name the inline rename selects: up to the extension for
    /// files (byte offsets).
    pub fn rename_selection(name: &str, is_directory: bool) -> std::ops::Range<usize> {
        match name.rfind('.') {
            Some(dot) if !is_directory && dot > 0 => 0..dot,
            _ => 0..name.len(),
        }
    }

    /// Move to…: the project root (`""`) and every folder that is not the moved
    /// entry or inside it, filtered by the search field.
    pub fn move_destinations(moving: &str, folders: &[String], query: &str) -> Vec<String> {
        let needle = query.trim().to_lowercase();
        let mut candidates: Vec<String> = folders
            .iter()
            .filter(|f| *f != moving && !f.starts_with(&format!("{moving}/")))
            .cloned()
            .collect();
        candidates.sort();
        std::iter::once(String::new())
            .chain(candidates)
            .filter(|f| {
                needle.is_empty()
                    || if f.is_empty() {
                        PROJECT_ROOT_LABEL
                    } else {
                        f.as_str()
                    }
                    .to_lowercase()
                    .contains(&needle)
            })
            .collect()
    }

    /// Where `path` lands when moved into `folder`.
    pub fn move_target(path: &str, folder: &str) -> String {
        let name = file_name(path);
        if folder.is_empty() {
            name.to_owned()
        } else {
            format!("{folder}/{name}")
        }
    }

    /// `path` after `from` was renamed or moved to `to`.
    pub fn relocate(path: &str, from: &str, to: &str) -> String {
        if path == from {
            to.to_owned()
        } else if let Some(rest) = path.strip_prefix(&format!("{from}/")) {
            format!("{to}/{rest}")
        } else {
            path.to_owned()
        }
    }

    pub fn delete_title(name: &str) -> String {
        format!("Delete {name}?")
    }

    pub fn delete_message(is_directory: bool) -> String {
        format!(
            "This action cannot be undone. This will permanently delete the {}.",
            if is_directory {
                "folder and all its contents"
            } else {
                "file"
            }
        )
    }
}

/// Content-search ordering (`sort` of `/rpc/projects/:project_id/search`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FileSearchSort {
    #[default]
    Relevance,
    ModifiedDescending,
    ModifiedAscending,
    NameAscending,
    NameDescending,
    PathAscending,
    PathDescending,
}

impl FileSearchSort {
    pub const ALL: [Self; 7] = [
        Self::Relevance,
        Self::ModifiedDescending,
        Self::ModifiedAscending,
        Self::NameAscending,
        Self::NameDescending,
        Self::PathAscending,
        Self::PathDescending,
    ];

    pub fn wire(self) -> &'static str {
        match self {
            Self::Relevance => "relevance",
            Self::ModifiedDescending => "modified-desc",
            Self::ModifiedAscending => "modified-asc",
            Self::NameAscending => "name-asc",
            Self::NameDescending => "name-desc",
            Self::PathAscending => "path-asc",
            Self::PathDescending => "path-desc",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Relevance => "Relevance",
            Self::ModifiedDescending => "Modified (new to old)",
            Self::ModifiedAscending => "Modified (old to new)",
            Self::NameAscending => "File name (A to Z)",
            Self::NameDescending => "File name (Z to A)",
            Self::PathAscending => "Path (A to Z)",
            Self::PathDescending => "Path (Z to A)",
        }
    }
}

/// One line of a content hit; `ranges` are byte ranges into `text`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileLineMatch {
    pub line_number: u64,
    pub text: String,
    pub ranges: Vec<std::ops::Range<usize>>,
}

/// One file of a search result. Name-only matches have no lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSearchHit {
    pub path: String,
    pub is_file: bool,
    pub lines: Vec<FileLineMatch>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileSearchResults {
    pub hits: Vec<FileSearchHit>,
    /// Files matched before the server's cap (at least `hits.len()`).
    pub total_files: usize,
    pub total_line_matches: usize,
    /// The cap was hit, so the totals are lower bounds.
    pub truncated: bool,
}

/// The Search panel's input rules (search-panel.tsx): the operator list,
/// `path:`/`file:` completion, history, and name highlighting.
pub mod search_input {
    use super::*;

    pub struct SearchOption {
        pub token: &'static str,
        pub description: &'static str,
        /// Inserted when the row is tapped; `None` rows only explain.
        pub insert: Option<&'static str>,
    }

    pub const OPTIONS: [SearchOption; 9] = [
        SearchOption {
            token: "path:",
            description: "match file path",
            insert: Some("path:"),
        },
        SearchOption {
            token: "file:",
            description: "match file name",
            insert: Some("file:"),
        },
        SearchOption {
            token: "content:",
            description: "match file content",
            insert: Some("content:"),
        },
        SearchOption {
            token: "tag:",
            description: "match #tag",
            insert: Some("tag:"),
        },
        SearchOption {
            token: "line:(…)",
            description: "keywords on the same line",
            insert: None,
        },
        SearchOption {
            token: "match-case:",
            description: "case-sensitive",
            insert: Some("match-case:"),
        },
        SearchOption {
            token: "\"…\"",
            description: "exact phrase",
            insert: None,
        },
        SearchOption {
            token: "/…/",
            description: "regular expression",
            insert: None,
        },
        SearchOption {
            token: "a OR b   -c",
            description: "logic: OR, exclude",
            insert: None,
        },
    ];

    pub const HISTORY_LIMIT: usize = 10;
    pub const SUGGESTION_LIMIT: usize = 20;
    /// Content results asked for per search.
    pub const RESULT_LIMIT: usize = 50;

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum Field {
        Path,
        File,
    }

    impl Field {
        fn token(self) -> &'static str {
            match self {
                Self::Path => "path",
                Self::File => "file",
            }
        }
    }

    /// An incomplete `path:`/`file:` at the end of the query.
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub struct TrailingOperator {
        pub field: Field,
        pub partial: String,
        /// Byte offset where `field:` starts.
        pub start: usize,
    }

    pub fn trailing_operator(query: &str) -> Option<TrailingOperator> {
        // The partial runs back from the end over characters other than space, `"`, `(` and `)`.
        let partial_start = query
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace() || matches!(c, '"' | '(' | ')'))
            .map_or(0, |(i, c)| i + c.len_utf8());
        let word = &query[partial_start..];
        for field in [Field::Path, Field::File] {
            let prefix = format!("{}:", field.token());
            if let Some(partial) = word.strip_prefix(&prefix) {
                let before = query[..partial_start].chars().last();
                if before.is_none_or(|c| c.is_whitespace() || c == '(') {
                    return Some(TrailingOperator {
                        field,
                        partial: partial.to_owned(),
                        start: partial_start,
                    });
                }
            }
        }
        None
    }

    /// The query with the trailing operator's partial replaced by `value`.
    pub fn complete(query: &str, active: &TrailingOperator, value: &str) -> String {
        format!("{}{}:{value}", &query[..active.start], active.field.token())
    }

    /// An option row's token appended, separated by a space when needed.
    pub fn insert(token: &str, query: &str) -> String {
        if !query.is_empty() && !query.ends_with(' ') {
            format!("{query} {token}")
        } else {
            format!("{query}{token}")
        }
    }

    /// Completions for `path:` (paths and matching ancestor folders) or `file:` (file names).
    pub fn suggestions(field: Field, partial: &str, hits: &[(String, bool)]) -> Vec<String> {
        let needle = partial.to_lowercase();
        let mut found = BTreeSet::new();
        for (path, is_file) in hits {
            let path = path.trim_start_matches('/');
            if field == Field::File {
                if *is_file && file_name(path).to_lowercase().contains(&needle) {
                    found.insert(file_name(path).to_owned());
                }
                continue;
            }
            if path.to_lowercase().contains(&needle) {
                found.insert(path.to_owned());
            }
            for folder in ancestors(path) {
                if folder.to_lowercase().contains(&needle) {
                    found.insert(folder);
                }
            }
        }
        let mut found: Vec<String> = found.into_iter().collect();
        found.sort_by(|a, b| {
            a.chars()
                .count()
                .cmp(&b.chars().count())
                .then_with(|| a.to_lowercase().cmp(&b.to_lowercase()))
        });
        found.truncate(SUGGESTION_LIMIT);
        found
    }

    /// Most recent first, de-duplicated, capped (lib/search-history.ts).
    pub fn push_history(query: &str, history: &[String]) -> Vec<String> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return history.to_vec();
        }
        std::iter::once(trimmed.to_owned())
            .chain(history.iter().filter(|h| *h != trimmed).cloned())
            .take(HISTORY_LIMIT)
            .collect()
    }

    const KNOWN_FIELDS: [&str; 12] = [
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
    ];

    /// Plain words of a query, lowercased, for highlighting name-only results.
    pub fn plain_needles(query: &str) -> Vec<String> {
        let mut needles = Vec::new();
        let mut rest = String::new();
        let mut in_quote = false;
        let mut quoted = String::new();
        for c in query.chars() {
            if c == '"' {
                if in_quote && !quoted.is_empty() {
                    needles.push(std::mem::take(&mut quoted));
                }
                quoted.clear();
                in_quote = !in_quote;
                rest.push(' ');
            } else if in_quote {
                quoted.push(c);
            } else {
                rest.push(c);
            }
        }
        if in_quote {
            // An unclosed quote stays part of the words, as the pattern needs both quotes.
            rest.push_str(&quoted);
        }
        let mut words = String::new();
        let mut in_regex = false;
        for c in rest.chars() {
            if c == '/' {
                in_regex = !in_regex;
                words.push(' ');
            } else if !in_regex {
                words.push(c);
            }
        }
        for raw in words.split_whitespace() {
            if raw == "OR" || raw.starts_with('-') {
                continue;
            }
            let mut token = raw.trim_start_matches('(').trim_end_matches(')');
            if let Some((field, value)) = token.split_once(':') {
                if KNOWN_FIELDS.contains(&field) {
                    token = value.strip_prefix('#').unwrap_or(value);
                }
            }
            if !token.is_empty() {
                needles.push(token.to_owned());
            }
        }
        needles
            .into_iter()
            .map(|n| n.to_lowercase())
            .filter(|n| !n.is_empty())
            .collect()
    }

    /// Case-insensitive occurrences of the needles in `text`, merged (byte ranges).
    pub fn needle_ranges(text: &str, needles: &[String]) -> Vec<std::ops::Range<usize>> {
        let haystack = text.to_lowercase();
        if needles.is_empty() || haystack.len() != text.len() {
            return Vec::new();
        }
        let mut ranges = Vec::new();
        for needle in needles.iter().filter(|n| !n.is_empty()) {
            let mut from = 0;
            while let Some(found) = haystack[from..].find(needle.as_str()) {
                let start = from + found;
                ranges.push(start..start + needle.len());
                from = start + needle.len();
            }
        }
        merge(ranges)
    }

    /// `3 files · 9 matches`, with `+` and `· top N` when the server capped the set.
    pub fn summary(files: usize, matches: usize, shown: usize, truncated: bool) -> String {
        format!(
            "{files}{} {} · {matches} {}{}",
            if truncated { "+" } else { "" },
            if files == 1 { "file" } else { "files" },
            if matches == 1 { "match" } else { "matches" },
            if truncated {
                format!(" · top {shown}")
            } else {
                String::new()
            }
        )
    }

    pub fn merge(mut ranges: Vec<std::ops::Range<usize>>) -> Vec<std::ops::Range<usize>> {
        ranges.sort_by_key(|r| r.start);
        let mut merged: Vec<std::ops::Range<usize>> = Vec::new();
        for range in ranges {
            match merged.last_mut() {
                Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
                _ => merged.push(range),
            }
        }
        merged
    }
}

/// UTF-16 offset ranges as byte ranges of `text` (the server counts UTF-16 units).
fn utf16_to_bytes(text: &str, ranges: &[[u32; 2]]) -> Vec<std::ops::Range<usize>> {
    let mut offsets = Vec::with_capacity(text.len() + 1);
    for (byte, c) in text.char_indices() {
        for _ in 0..c.len_utf16() {
            offsets.push(byte);
        }
    }
    offsets.push(text.len());
    ranges
        .iter()
        .filter(|[a, b]| a <= b && (*b as usize) < offsets.len())
        .map(|[a, b]| offsets[*a as usize]..offsets[*b as usize])
        .collect()
}

/// Files and Search over the paired desktop (lib/project-client.ts,
/// lib/directory-map-client.ts).
#[derive(Clone)]
pub struct FilesService {
    calls: PanelCalls,
}

impl FilesService {
    pub fn new(calls: PanelCalls) -> Self {
        Self { calls }
    }

    pub fn client(&self) -> &Client {
        self.calls.client()
    }

    /// Absolute path of the checkout root on the desktop (Copy Full Path).
    pub async fn checkout_root(&self, scope: &CheckoutScope) -> Result<String, ApiError> {
        match scope {
            CheckoutScope::Project(id) => {
                let project: Value = self
                    .calls
                    .json(HttpMethod::Get, &["rpc", "projects", id], &[], None)
                    .await?;
                project["project"]["git_repo_path"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "The project"))
            }
            CheckoutScope::Run(session) => self
                .calls
                .run(session)
                .await?
                .worktree_path
                .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "The worktree")),
        }
    }

    /// The project's display name (the tree's root row).
    pub async fn project_name(&self, project_id: &str) -> Result<String, ApiError> {
        let project: Value = self
            .calls
            .json(HttpMethod::Get, &["rpc", "projects", project_id], &[], None)
            .await?;
        Ok(project["project"]["name"].as_str().unwrap_or("").to_owned())
    }

    /// Every entry of the checkout, recursively, as the server lists them.
    pub async fn entries(&self, scope: &CheckoutScope) -> Result<Vec<FileTreeEntry>, ApiError> {
        let mut segments = self.calls.base(scope).await?;
        segments.push("entries".into());
        let envelope: ProjectEntriesEnvelope = self
            .calls
            .json(HttpMethod::Get, &segments, &[("recursive", "true")], None)
            .await?;
        let mut flat = Vec::new();
        fn collect(entries: Vec<ProjectEntry>, flat: &mut Vec<FileTreeEntry>) {
            for entry in entries {
                flat.push(FileTreeEntry::new(
                    entry.relative_path,
                    entry.entry_type == "directory",
                ));
                collect(entry.children.unwrap_or_default(), flat);
            }
        }
        collect(envelope.entries, &mut flat);
        flat.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(flat)
    }

    /// Root-relative paths a run changed against its base.
    pub async fn changed_paths(&self, session_id: &str) -> Result<Vec<String>, ApiError> {
        let run = self.calls.run(session_id).await?;
        let mut paths: Vec<String> = self
            .calls
            .diff_snapshot(&run.id, true)
            .await?
            .iter()
            .map(|c| c.path().to_owned())
            .collect();
        paths.sort();
        Ok(paths)
    }

    /// Signals once on subscription, then whenever files of the checkout change on disk.
    pub fn changes(&self, scope: CheckoutScope) -> mpsc::Receiver<()> {
        self.calls.invalidations(scope, &["files"])
    }

    /// `GET /rpc/projects/:id/search?kind=content`: smart case unless Match
    /// Case sends `case=sensitive`.
    pub async fn search_content(
        &self,
        project_id: &str,
        query: &str,
        match_case: bool,
        sort: FileSearchSort,
        limit: usize,
    ) -> Result<FileSearchResults, ApiError> {
        if query.trim().is_empty() {
            return Ok(FileSearchResults::default());
        }
        let limit = limit.to_string();
        let mut parameters = vec![
            ("q", query),
            ("kind", "content"),
            ("limit", limit.as_str()),
            ("sort", sort.wire()),
        ];
        if match_case {
            parameters.push(("case", "sensitive"));
        }
        let response: ProjectSearchResponse = self
            .calls
            .json(
                HttpMethod::Get,
                &["rpc", "projects", project_id, "search"],
                &parameters,
                None,
            )
            .await?;
        Ok(FileSearchResults {
            total_files: response.total_files,
            total_line_matches: response.total_line_matches,
            truncated: response.truncated,
            hits: response.results.into_iter().map(hit).collect(),
        })
    }

    /// `kind=name`, as the `path:`/`file:` completion asks; an empty query asks nothing.
    pub async fn search_names(
        &self,
        project_id: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<FileSearchHit>, ApiError> {
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.to_string();
        let response: ProjectSearchResponse = self
            .calls
            .json(
                HttpMethod::Get,
                &["rpc", "projects", project_id, "search"],
                &[("q", query), ("kind", "name"), ("limit", limit.as_str())],
                None,
            )
            .await?;
        Ok(response.results.into_iter().map(hit).collect())
    }

    pub async fn create_file(
        &self,
        project_id: &str,
        path: &str,
        content: &str,
    ) -> Result<(), ApiError> {
        self.write(
            HttpMethod::Put,
            project_id,
            "file",
            json!({"relative_path": path, "content": content}),
        )
        .await
    }

    pub async fn create_directory(&self, project_id: &str, path: &str) -> Result<(), ApiError> {
        self.write(
            HttpMethod::Post,
            project_id,
            "directory",
            json!({"relative_path": path}),
        )
        .await
    }

    /// Rename or move.
    pub async fn rename(&self, project_id: &str, from: &str, to: &str) -> Result<(), ApiError> {
        self.write(
            HttpMethod::Post,
            project_id,
            "rename",
            json!({"old_relative_path": from, "new_relative_path": to}),
        )
        .await
    }

    pub async fn copy(&self, project_id: &str, from: &str, to: &str) -> Result<(), ApiError> {
        self.write(
            HttpMethod::Post,
            project_id,
            "copy",
            json!({"source_relative_path": from, "dest_relative_path": to}),
        )
        .await
    }

    pub async fn delete(&self, project_id: &str, path: &str) -> Result<(), ApiError> {
        self.calls
            .send(
                HttpMethod::Delete,
                &["rpc", "projects", project_id, "file"],
                &[("relative_path", path)],
                None,
            )
            .await
            .map(drop)
    }

    async fn write(
        &self,
        method: HttpMethod,
        project_id: &str,
        verb: &str,
        body: Value,
    ) -> Result<(), ApiError> {
        self.calls
            .send(
                method,
                &["rpc", "projects", project_id, verb],
                &[],
                Some(body),
            )
            .await
            .map(drop)
    }
}

fn hit(result: server_contract::ProjectSearchResult) -> FileSearchHit {
    FileSearchHit {
        path: result.path,
        is_file: result.is_file,
        lines: result
            .line_matches
            .into_iter()
            .map(|line| FileLineMatch {
                line_number: line.line_number,
                ranges: utf16_to_bytes(&line.line_content, &line.ranges),
                text: line.line_content,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::naming::*;
    use super::search_input::*;
    use super::*;
    use crate::services::checkout::testing::*;

    fn paths(rows: &[TreeRow]) -> Vec<(&str, usize)> {
        rows.iter()
            .map(|r| (r.entry.path.as_str(), r.depth))
            .collect()
    }

    #[test]
    fn the_tree_lists_folders_first_and_opens_expanded_ones() {
        let tree = FileTree::new(vec![
            FileTreeEntry::new("b.md", false),
            FileTreeEntry::new("src", true),
            FileTreeEntry::new("src/file10.ts", false),
            FileTreeEntry::new("src/file2.ts", false),
            FileTreeEntry::new("A.md", false),
        ]);
        assert_eq!(
            paths(&tree.rows(|_| false)),
            [("src", 1), ("A.md", 1), ("b.md", 1)]
        );
        assert_eq!(
            paths(&tree.rows(|p| p == "src")),
            [
                ("src", 1),
                ("src/file2.ts", 2),
                ("src/file10.ts", 2),
                ("A.md", 1),
                ("b.md", 1)
            ]
        );
        let changed =
            FileTree::changed(&["/src/a/x.ts".into(), "src\\b.ts".into(), "src/b.ts".into()]);
        assert_eq!(
            paths(&changed.rows(|_| true)),
            [("src", 1), ("src/a", 2), ("src/a/x.ts", 3), ("src/b.ts", 2)]
        );
        assert_eq!(ancestors("a/b/c.md"), ["a", "a/b"]);
        assert_eq!(parent("a/b/c.md"), "a/b");
        assert_eq!(parent("c.md"), "");
    }

    #[test]
    fn naming_follows_the_desktop() {
        assert_eq!(
            new_entry_name(NewEntryKind::Markdown, &["New file.md"]),
            "New file 2.md"
        );
        assert_eq!(new_entry_name(NewEntryKind::Folder, &[]), "New folder");
        assert_eq!(duplicate_name("a.md", false, &["a copy.md"]), "a copy 2.md");
        assert_eq!(duplicate_name(".env", false, &[]), ".env copy");
        assert_eq!(duplicate_name("dir.v1", true, &[]), "dir.v1 copy");
        let existing: HashSet<String> = ["docs/b.md".to_owned()].into();
        assert_eq!(
            rename_target("docs/a.md", "c.md", &existing),
            Some("docs/c.md".into())
        );
        assert_eq!(rename_target("docs/a.md", "b.md", &existing), None);
        assert_eq!(rename_target("docs/a.md", " a.md ", &existing), None);
        assert_eq!(rename_target("docs/a.md", "x/y", &existing), None);
        assert_eq!(rename_selection("notes.md", false), 0..5);
        assert_eq!(rename_selection("notes.md", true), 0..8);
        assert_eq!(
            move_destinations("docs", &["docs".into(), "docs/x".into(), "src".into()], ""),
            ["", "src"]
        );
        assert_eq!(move_destinations("a", &["src".into()], "root"), [""]);
        assert_eq!(move_target("docs/a.md", ""), "a.md");
        assert_eq!(relocate("docs/x/y.md", "docs", "notes"), "notes/x/y.md");
        assert_eq!(relocate("docs2/y.md", "docs", "notes"), "docs2/y.md");
        assert!(initial_content(NewEntryKind::Database, "/notes/")
            .contains("include: [\"notes/**/*.md\"]"));
        assert_eq!(
            delete_message(true),
            "This action cannot be undone. This will permanently delete the folder and all its contents."
        );
    }

    #[test]
    fn search_input_completes_operators_and_highlights_words() {
        let active = trailing_operator("todo path:src/a").unwrap();
        assert_eq!(active.field, Field::Path);
        assert_eq!(active.partial, "src/a");
        assert_eq!(
            complete("todo path:src/a", &active, "src/app"),
            "todo path:src/app"
        );
        assert_eq!(trailing_operator("(file:").unwrap().partial, "");
        assert_eq!(trailing_operator("xpath:a"), None);
        assert_eq!(trailing_operator("path:a b"), None);
        assert_eq!(insert("file:", "todo"), "todo file:");
        assert_eq!(insert("file:", ""), "file:");
        assert_eq!(
            suggestions(
                Field::Path,
                "do",
                &[("docs/a.md".into(), true), ("src/docs/b.md".into(), true)]
            ),
            ["docs", "src/docs", "docs/a.md", "src/docs/b.md"]
        );
        assert_eq!(
            suggestions(
                Field::File,
                "a",
                &[("docs/a.md".into(), true), ("x/abc".into(), false)]
            ),
            ["a.md"]
        );
        assert_eq!(
            plain_needles("\"Exact Phrase\" Foo OR -bar path:Src tag:#urgent /re.x/ (Baz)"),
            ["exact phrase", "foo", "src", "urgent", "baz"]
        );
        assert_eq!(
            needle_ranges("README.md", &["read".into(), "ad".into()]),
            vec![0..4]
        );
        assert_eq!(push_history(" a ", &["b".into(), "a".into()]), ["a", "b"]);
        assert_eq!(summary(3, 9, 3, false), "3 files · 9 matches");
        assert_eq!(summary(1, 1, 50, true), "1+ file · 1 match · top 50");
    }

    #[tokio::test(start_paused = true)]
    async fn entries_flatten_the_nested_listing() {
        let desk = desk(
            |method, path, query, _| match (method, path) {
                ("GET", "/rpc/projects/p/entries") => {
                    assert_eq!(query["recursive"], "true");
                    reply(
                        200,
                        json!({"entries": [
                            {"type": "directory", "name": "src", "displayName": "src", "relativePath": "src", "extension": null, "hasChildren": true, "size": null, "modifiedAt": null, "createdAt": null,
                             "children": [{"type": "file", "name": "a.ts", "displayName": "a.ts", "relativePath": "src/a.ts", "extension": "ts", "hasChildren": false, "size": 1, "modifiedAt": null, "createdAt": null}]},
                            {"type": "file", "name": "README.md", "displayName": "README.md", "relativePath": "README.md", "extension": "md", "hasChildren": false, "size": 1, "modifiedAt": null, "createdAt": null},
                        ]}),
                    )
                }
                _ => None,
            },
            |_, _| vec![],
        );
        let files = FilesService::new(PanelCalls::new(client(&desk)));
        let entries = files
            .entries(&CheckoutScope::Project("p".into()))
            .await
            .unwrap();
        assert_eq!(
            entries,
            [
                FileTreeEntry::new("README.md", false),
                FileTreeEntry::new("src", true),
                FileTreeEntry::new("src/a.ts", false)
            ]
        );
        files.client().link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn search_sends_the_grammar_and_maps_utf16_ranges() {
        let desk = desk(
            |_, path, query, _| match path {
                "/rpc/projects/p/search" if query["kind"] == "content" => {
                    assert_eq!(query["case"], "sensitive");
                    assert_eq!(query["sort"], "path-asc");
                    reply(
                        200,
                        json!({"results": [{"path": "a.md", "is_file": true, "match_type": "content", "modified_at": null,
                            "line_matches": [{"line_number": 3, "line_content": "é todo", "ranges": [[2, 6]]}]}],
                            "total_files": 1, "total_line_matches": 1, "truncated": false}),
                    )
                }
                _ => None,
            },
            |_, _| vec![],
        );
        let files = FilesService::new(PanelCalls::new(client(&desk)));
        let found = files
            .search_content("p", "todo", true, FileSearchSort::PathAscending, 50)
            .await
            .unwrap();
        let line = &found.hits[0].lines[0];
        assert_eq!(&line.text[line.ranges[0].clone()], "todo");
        assert_eq!(
            files
                .search_content("p", "  ", false, FileSearchSort::Relevance, 50)
                .await
                .unwrap(),
            FileSearchResults::default()
        );
        files.client().link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn writes_send_the_desktops_bodies_and_surface_refusals() {
        let desk = desk(
            |method, path, query, body| match (method, path) {
                ("PUT", "/rpc/projects/p/file") => {
                    assert_eq!(
                        body,
                        &json!({"relative_path": "New file.md", "content": ""})
                    );
                    reply(200, json!({}))
                }
                ("POST", "/rpc/projects/p/rename") => {
                    assert_eq!(
                        body,
                        &json!({"old_relative_path": "a", "new_relative_path": "b"})
                    );
                    reply(409, json!({"message": "destination exists"}))
                }
                ("DELETE", "/rpc/projects/p/file") => {
                    assert_eq!(query["relative_path"], "a.md");
                    reply(200, json!({}))
                }
                _ => None,
            },
            |_, _| vec![],
        );
        let files = FilesService::new(PanelCalls::new(client(&desk)));
        files.create_file("p", "New file.md", "").await.unwrap();
        assert_eq!(
            files.rename("p", "a", "b").await.unwrap_err().message,
            "destination exists"
        );
        files.delete("p", "a.md").await.unwrap();
        files.client().link().stop();
    }
}
