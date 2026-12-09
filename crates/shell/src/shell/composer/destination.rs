//! Resolve a composer's project independently of the send and tray consumers.
use std::path::Path;

use backend_protocol::{Project, ProjectId};
use workspace::ProjectState;

use crate::shell::{session::ProjectPaths, ExecutionOptionsState};

pub(in crate::shell) fn resolve_active_project_destination(
    active_project: Option<&ProjectState>,
    project_key: &str,
    paths: &ProjectPaths,
) -> (Option<ProjectId>, Option<String>) {
    if let Some(project_id) = active_project.and_then(|project| project.server_project_id) {
        return (Some(project_id), None);
    }
    // The mounted layout already has a project identity while registration
    // and workspace selection are catching up. Never interpret the scratch
    // layout's "general" key as a filesystem destination.
    let root = active_project
        .map(|project| project.root.as_path())
        .or_else(|| {
            let root = Path::new(project_key);
            root.is_absolute().then_some(root)
        });
    let Some(root) = root else {
        return (None, None);
    };
    if let Some(project_id) = paths.project_id(root) {
        (Some(project_id), None)
    } else {
        (None, Some(paths.resolved_path(root)))
    }
}

pub(in crate::shell) fn resolve_composer_destination(
    tab_project_id: Option<ProjectId>,
    execution: Option<&ExecutionOptionsState>,
    active_destination: (Option<ProjectId>, Option<String>),
    projects: &[Project],
) -> (Option<ProjectId>, Option<String>) {
    // Task/card ownership wins. Otherwise retain the destination resolved by
    // this composer's branch request, even if another project is now active.
    let (project_id, fallback_path) = if let Some(id) = tab_project_id {
        (
            Some(id),
            execution
                .filter(|state| state.project_id == Some(id))
                .and_then(|state| state.project_path.clone()),
        )
    } else if let Some(state) = execution.filter(|state| {
        state.project_id.is_some()
            || state
                .project_path
                .as_ref()
                .is_some_and(|path| !path.trim().is_empty())
    }) {
        (state.project_id, state.project_path.clone())
    } else {
        active_destination
    };
    let workspace_path = project_id
        .and_then(|id| projects.iter().find(|project| project.id == id))
        .map(|project| project.git_repo_path.clone())
        .filter(|path| !path.trim().is_empty())
        .or(fallback_path.filter(|path| !path.trim().is_empty()));
    (project_id, workspace_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;
    use workspace::{TabKind, WorkspaceState};

    fn resolve_active_project_destination(
        active: Option<&ProjectState>,
        key: &str,
        projects: &[Project],
    ) -> (Option<ProjectId>, Option<String>) {
        let paths = ProjectPaths::default();
        paths.prepare(
            projects,
            active
                .map(|project| project.root.as_path())
                .into_iter()
                .chain([Path::new(key)]),
        );
        super::resolve_active_project_destination(active, key, &paths)
    }

    fn project(number: u128) -> Project {
        serde_json::from_value(serde_json::json!({
            "id": Uuid::from_u128(number), "name": "fresh project",
            "git_repo_path": format!("/projects/{number}"),
            "is_general": false,
            "created_at": "2026-11-30T16:54:11Z", "updated_at": "2026-11-30T16:54:11Z"
        }))
        .unwrap()
    }

    fn execution(project: &Project) -> ExecutionOptionsState {
        ExecutionOptionsState {
            project_id: Some(project.id),
            project_path: None,
            generation: 1,
            use_worktree: true,
            is_repository: true,
            base_branch: Some("main".into()),
            branches: Vec::new(),
            branch_query: String::new(),
            loading: false,
            error: None,
        }
    }

    #[test]
    fn just_registered_home_resolves_before_active_project_is_attached() {
        let workspace = WorkspaceState::empty();
        assert!(matches!(
            workspace.layout.active_tab().unwrap().kind,
            TabKind::Overview
        ));
        let project = project(1);
        assert_eq!(
            resolve_active_project_destination(
                workspace.active_project(),
                &project.git_repo_path,
                std::slice::from_ref(&project)
            ),
            (Some(project.id), None),
        );
    }

    #[test]
    fn home_uses_the_project_already_resolved_for_its_branches_tray() {
        let project = project(1);
        let state = execution(&project);
        // Branch loading can ensure the project before the project feed or
        // workspace selection has caught up.
        assert_eq!(
            resolve_composer_destination(None, Some(&state), (None, None), &[]),
            (Some(project.id), None),
        );
    }

    #[test]
    fn home_of_another_project_does_not_send_to_the_active_project() {
        let home = project(1);
        let active = project(2);
        let state = execution(&home);
        assert_eq!(
            resolve_composer_destination(
                None,
                Some(&state),
                (Some(active.id), None),
                &[home.clone(), active]
            ),
            (Some(home.id), Some(home.git_repo_path)),
        );
    }

    #[test]
    fn home_retains_its_path_while_project_registration_is_in_flight() {
        let project = project(1);
        let mut state = execution(&project);
        state.project_id = None;
        state.project_path = Some(project.git_repo_path.clone());
        assert_eq!(
            resolve_composer_destination(None, Some(&state), (None, None), &[]),
            (None, Some(project.git_repo_path)),
        );
    }

    #[test]
    fn explicit_surface_project_never_borrows_another_projects_path() {
        let home = project(1);
        let other = project(2);
        assert_eq!(
            resolve_composer_destination(
                Some(home.id),
                Some(&execution(&other)),
                (None, Some(other.git_repo_path)),
                &[],
            ),
            (Some(home.id), None),
        );
    }

    #[test]
    fn active_project_without_server_id_uses_the_registered_project_by_path() {
        let project = project(1);
        let local = ProjectState::new(&project.git_repo_path);
        assert_eq!(
            resolve_active_project_destination(
                Some(&local),
                &project.git_repo_path,
                std::slice::from_ref(&project)
            ),
            (Some(project.id), None),
        );
        assert_eq!(
            resolve_active_project_destination(None, "general", &[]),
            (None, None)
        );
    }
}
