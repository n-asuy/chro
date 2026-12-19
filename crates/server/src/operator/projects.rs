//! Projects: the repositories and folders sessions run in.

use std::path::PathBuf;

use axum::{
    extract::{Path, State},
    Json,
};
use db::models::ProjectRecord;
use server_contract::operator::api::{EnsureProject, ProjectList, ProjectView};

use super::{selectors, views::project_view, V1Result, V1};
use crate::AppState;

pub(crate) async fn list(State(state): State<AppState>) -> V1Result<ProjectList> {
    let general = ProjectRecord::general_project_ids(state.pool()).await?;
    let projects = ProjectRecord::list_all(state.pool())
        .await?
        .iter()
        // The hidden project behind scratch chats is not something to address.
        .filter(|project| !general.contains(&project.id))
        .map(project_view)
        .collect();
    Ok(V1(ProjectList { projects }))
}

pub(crate) async fn show(
    State(state): State<AppState>,
    Path(selector): Path<String>,
) -> V1Result<ProjectView> {
    let project = selectors::project(state.pool(), &selector).await?;
    Ok(V1(project_view(&project)))
}

pub(crate) async fn ensure(
    State(state): State<AppState>,
    Json(body): Json<EnsureProject>,
) -> V1Result<ProjectView> {
    let project =
        selectors::project_ensuring(state.runtime(), &format!("path:{}", body.path)).await?;
    state.spawn_index_prewarm(PathBuf::from(&project.git_repo_path));
    Ok(V1(project_view(&project)))
}

#[cfg(test)]
mod tests {
    use futures::{FutureExt, StreamExt};
    use log_types::{LogEntry, UiEventKind};

    use super::*;

    /// Every `ProjectsChanged` the app event bus holds so far.
    fn projects_changed_events(state: &AppState) -> usize {
        let mut events = state.runtime().events().ui_events();
        let mut count = 0;
        while let Some(Some(entry)) = events.next().now_or_never() {
            if matches!(entry, LogEntry::UiEvent(payload) if payload.kind == UiEventKind::ProjectsChanged)
            {
                count += 1;
            }
        }
        count
    }

    /// `chro project add` registers the folder and tells open windows, which
    /// hold the project list from their launch, to reload it. Adding a
    /// registered folder again changes nothing and raises nothing.
    #[tokio::test]
    async fn adding_a_project_tells_open_windows_once() {
        let app = crate::test_support::app().await;
        let folder = app.dir.path().join("added-from-cli");
        std::fs::create_dir_all(&folder).unwrap();
        let body = || {
            Json(EnsureProject {
                path: folder.to_string_lossy().into_owned(),
            })
        };
        assert_eq!(projects_changed_events(&app.state), 0);

        let V1(added) = ensure(State(app.state.clone()), body()).await.unwrap();
        assert_eq!(projects_changed_events(&app.state), 1);

        let V1(again) = ensure(State(app.state.clone()), body()).await.unwrap();
        assert_eq!(again.id, added.id);
        assert_eq!(projects_changed_events(&app.state), 1);
    }
}
