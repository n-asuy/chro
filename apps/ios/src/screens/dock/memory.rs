//! What the Files and Search panels keep while the dock sheet is closed or
//! replaced by one of their own sheets (SwiftUI app: Files/FilesDockState.swift;
//! the desktop keeps the same in its files and right-dock stores).
use crate::services::checkout::CheckoutScope;
use crate::services::files::{ancestors, naming, search_input, FileSearchSort};
use crate::store::Defaults;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The session tree's two views (files-store `worktreeScopeView`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TreeView {
    #[default]
    Changed,
    All,
}

/// A delete waiting for its confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingDelete {
    pub project_id: String,
    pub path: String,
    pub is_directory: bool,
}

/// The Search panel of one project.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchState {
    pub query: String,
    pub match_case: bool,
    pub sort: FileSearchSort,
    pub collapsed: HashSet<String>,
}

/// The project root row's key in the expanded set.
pub const ROOT_KEY: &str = "";
const HISTORY_KEY: &str = "chro.search-history";

pub struct DockMemory {
    defaults: Arc<dyn Defaults>,
    pub tree_view: TreeView,
    expanded: HashMap<CheckoutScope, HashSet<String>>,
    selected: HashMap<CheckoutScope, String>,
    /// The entry whose name is being edited inline.
    pub renaming: Option<(CheckoutScope, String)>,
    searches: HashMap<String, SearchState>,
    history: Vec<String>,
}

impl DockMemory {
    pub fn new(defaults: Arc<dyn Defaults>) -> Self {
        // History is per device (lib/search-history.ts), kept as a JSON list.
        let history = defaults
            .string(HISTORY_KEY)
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        Self {
            defaults,
            tree_view: TreeView::Changed,
            expanded: HashMap::new(),
            selected: HashMap::new(),
            renaming: None,
            searches: HashMap::new(),
            history,
        }
    }

    pub fn expanded(&self, scope: &CheckoutScope) -> HashSet<String> {
        self.expanded
            .get(scope)
            .cloned()
            .unwrap_or_else(|| [ROOT_KEY.to_owned()].into())
    }

    pub fn is_expanded(&self, path: &str, scope: &CheckoutScope) -> bool {
        self.expanded
            .get(scope)
            .map_or(path == ROOT_KEY, |set| set.contains(path))
    }

    pub fn toggle(&mut self, path: &str, scope: &CheckoutScope) {
        let mut set = self.expanded(scope);
        if !set.remove(path) {
            set.insert(path.to_owned());
        }
        self.expanded.insert(scope.clone(), set);
    }

    /// Opens the root and every folder above `path` (and `path` itself when asked).
    pub fn reveal(&mut self, path: &str, scope: &CheckoutScope, including_self: bool) {
        let mut set = self.expanded(scope);
        set.insert(ROOT_KEY.to_owned());
        set.extend(ancestors(path));
        if including_self {
            set.insert(path.to_owned());
        }
        self.expanded.insert(scope.clone(), set);
    }

    /// Collapse all: every folder closes, the root stays open.
    pub fn collapse_all(&mut self, scope: &CheckoutScope) {
        self.expanded
            .insert(scope.clone(), [ROOT_KEY.to_owned()].into());
    }

    pub fn selected(&self, scope: &CheckoutScope) -> Option<&str> {
        self.selected.get(scope).map(String::as_str)
    }

    pub fn select(&mut self, path: Option<String>, scope: &CheckoutScope) {
        match path {
            Some(path) => self.selected.insert(scope.clone(), path),
            None => self.selected.remove(scope),
        };
    }

    /// Keeps expansion and selection on an entry that was renamed or moved.
    pub fn relocate(&mut self, from: &str, to: &str, scope: &CheckoutScope) {
        let moved = self
            .expanded(scope)
            .iter()
            .map(|p| naming::relocate(p, from, to))
            .collect();
        self.expanded.insert(scope.clone(), moved);
        if let Some(selected) = self.selected.get_mut(scope) {
            *selected = naming::relocate(selected, from, to);
        }
    }

    /// Starts the inline rename of a just-created or picked entry.
    pub fn begin_rename(&mut self, path: &str, scope: &CheckoutScope) {
        self.reveal(path, scope, false);
        self.select(Some(path.to_owned()), scope);
        self.renaming = Some((scope.clone(), path.to_owned()));
    }

    pub fn search(&self, project_id: &str) -> SearchState {
        self.searches.get(project_id).cloned().unwrap_or_default()
    }

    pub fn update_search(&mut self, project_id: &str, change: impl FnOnce(&mut SearchState)) {
        let mut state = self.search(project_id);
        change(&mut state);
        self.searches.insert(project_id.to_owned(), state);
    }

    pub fn history(&self) -> &[String] {
        &self.history
    }

    pub fn remember(&mut self, query: &str) {
        self.set_history(search_input::push_history(query, &self.history));
    }

    pub fn clear_history(&mut self) {
        self.set_history(Vec::new());
    }

    fn set_history(&mut self, history: Vec<String>) {
        self.history = history;
        let json = serde_json::to_string(&self.history).unwrap_or_default();
        self.defaults.set_string(HISTORY_KEY, Some(&json));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemoryDefaults;

    #[test]
    fn the_tree_remembers_expansion_and_selection_per_checkout() {
        let defaults = Arc::new(MemoryDefaults::default());
        let mut memory = DockMemory::new(defaults.clone());
        let project = CheckoutScope::Project("p".into());
        let run = CheckoutScope::Run("s".into());
        assert!(memory.is_expanded(ROOT_KEY, &project));
        memory.reveal("docs/a/b.md", &project, false);
        assert!(memory.is_expanded("docs/a", &project));
        assert!(!memory.is_expanded("docs", &run));
        memory.begin_rename("docs/a/b.md", &project);
        memory.relocate("docs", "notes", &project);
        assert!(memory.is_expanded("notes/a", &project));
        assert_eq!(memory.selected(&project), Some("notes/a/b.md"));
        memory.collapse_all(&project);
        assert_eq!(memory.expanded(&project), [ROOT_KEY.to_owned()].into());
        memory.remember("todo");
        memory.remember("fixme");
        assert_eq!(DockMemory::new(defaults).history(), ["fixme", "todo"]);
    }
}
