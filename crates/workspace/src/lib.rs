//! Workspace state: the coordination root of the application.
//!
//! It owns the projects, the tab manager (each tab a split layout of panes),
//! the right panel, the git runtime, and the conversation runtime. Panes
//! (terminal, chat, browser, editor) are child views built elsewhere from the
//! ids this state holds; the workspace never depends on a UI framework.

pub mod chrome;
pub mod conversation_runtime;
pub mod git_refresh;
pub mod ids;
pub mod navigation;
pub mod palette;
pub mod pane_layout;
pub mod persistence;
pub mod project;

pub use chrome::{
    LeftDockPanel, LeftDockState, RightDockPanel, RightDockState, WorkspaceChromeState,
    DEFAULT_DOCK_WIDTH, MAX_DOCK_WIDTH, MIN_DOCK_WIDTH,
};
pub use conversation_runtime::ConversationRuntime;
pub use git_refresh::{DiffSummary, GitRuntime, RefreshState};
pub use ids::{
    BrowserViewId, ChatSessionId, PaneId, ProjectId, SplitId, TabId, TerminalId, WorkspaceId,
};
pub use navigation::{NavigationEntry, NavigationHistory};
pub use palette::{
    build_palette_sections, CommandPaletteState, PaletteCommand, PaletteItem, PaletteProject,
    PaletteSection, PaletteSectionId, PaletteSession,
};
pub use pane_layout::{
    DropEdge, OpenTabOptions, OpenTabResult, PaneLayout, PaneLeaf, PaneNode, PaneSplit,
    SplitDirection, Tab, TabKind, TabPatch, MIN_SPLIT_PERCENT,
};
pub use persistence::{
    migrate_original_ui_state, OriginalUiStateMigration, PersistedWorkspaceUi,
    WorkspacePersistenceError, WorkspaceUiState, WORKSPACE_UI_SCHEMA_VERSION,
};
pub use project::{FileIndexSelection, ProjectState, Worktree};

pub struct WorkspaceState {
    pub workspace_id: WorkspaceId,
    pub projects: Vec<ProjectState>,
    pub active_project: Option<ProjectId>,
    pub layout: PaneLayout,
    pub chrome: WorkspaceChromeState,
    pub command_palette: CommandPaletteState,
    pub navigation: NavigationHistory,
    pub conversation_runtime: ConversationRuntime,
    pub git: GitRuntime,
}

impl WorkspaceState {
    /// A workspace with no fabricated project selection.
    ///
    /// Normal desktop launches do not have an implicit filesystem project.
    /// A project is attached later from an explicit route, window request, or
    /// user selection after the backend state has hydrated.
    pub fn empty() -> Self {
        Self {
            workspace_id: WorkspaceId::new(),
            active_project: None,
            projects: Vec::new(),
            layout: PaneLayout::with_tab(Tab::new(TabKind::Overview)),
            chrome: WorkspaceChromeState::default(),
            command_palette: CommandPaletteState::default(),
            navigation: NavigationHistory::default(),
            conversation_runtime: ConversationRuntime::new(),
            git: GitRuntime::default(),
        }
    }

    /// A fresh workspace opens the project's real overview surface. It never
    /// manufactures a conversation, file tree, branch, or diff fixture.
    pub fn new(project: ProjectState) -> Self {
        let first_tab = Tab::new(TabKind::Overview);
        Self {
            workspace_id: WorkspaceId::new(),
            active_project: Some(project.project_id),
            projects: vec![project],
            layout: PaneLayout::with_tab(first_tab),
            chrome: WorkspaceChromeState::default(),
            command_palette: CommandPaletteState::default(),
            navigation: NavigationHistory::default(),
            conversation_runtime: ConversationRuntime::new(),
            git: GitRuntime::default(),
        }
    }

    pub fn active_project(&self) -> Option<&ProjectState> {
        let id = self.active_project?;
        self.projects.iter().find(|p| p.project_id == id)
    }

    /// The file-index selection the watchers should attach to.
    pub fn selection(&self) -> Option<FileIndexSelection> {
        self.active_project().map(ProjectState::selection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_workspace_has_an_overview_without_inventing_a_project() {
        let workspace = WorkspaceState::empty();
        assert!(workspace.projects.is_empty());
        assert!(workspace.active_project().is_none());
        assert!(matches!(
            workspace.layout.active_tab().map(|tab| &tab.kind),
            Some(TabKind::Overview)
        ));
    }
}
