//! Builds the truthful first-window workspace state. It is cheap and
//! synchronous and never invents tabs, conversations, worktrees, or files.

use workspace::{ProjectState, WorkspaceState};

/// Create the workspace shown in a new window.
///
/// Only an explicit workspace request is allowed to create a local project.
/// macOS launches application bundles with `/` as their current directory;
/// treating that process detail as a project creates a phantom `/` entry and
/// sends invalid git/file requests before the user's real state is hydrated.
pub fn create_initial_workspace(initial_workspace_path: Option<&str>) -> WorkspaceState {
    match initial_workspace_path.filter(|path| !path.trim().is_empty()) {
        Some(path) => WorkspaceState::new(ProjectState::new(path)),
        None => WorkspaceState::empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_launch_does_not_adopt_the_process_working_directory() {
        let workspace = create_initial_workspace(None);
        assert!(workspace.active_project().is_none());
        assert!(workspace.projects.is_empty());
    }

    #[test]
    fn explicit_window_workspace_is_available_before_hydration() {
        let workspace = create_initial_workspace(Some("/repo"));
        assert_eq!(
            workspace
                .active_project()
                .map(|project| project.root.as_path()),
            Some(std::path::Path::new("/repo"))
        );
    }
}
