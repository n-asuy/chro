//! Cookie-readable filesystem assets are confined to roots opened by the app.
use std::path::{Path, PathBuf};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

use crate::{ApiError, AppState};

/// One directory tree served by the path-based asset endpoints, named the way
/// its URLs name it. A preview grant (the cookie for native webviews, the
/// capability prefix for the browser client) never reaches beyond one root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AssetRoot {
    Project(String),
    TaskRun(String),
    /// A base64url-encoded absolute directory path.
    Workspace(String),
}

impl AssetRoot {
    /// The root an asset URL path belongs to, for example
    /// `/rpc/projects/<id>/asset/docs/index.html`.
    pub(crate) fn from_asset_path(path: &str) -> Option<Self> {
        let parts = path.split('/').collect::<Vec<_>>();
        match parts.as_slice() {
            ["", "rpc", "filesystem", "workspace-asset", root, ..] if !root.is_empty() => {
                Some(Self::Workspace((*root).to_owned()))
            }
            ["", "rpc", "projects", id, "asset", _, ..] if !id.is_empty() => {
                Some(Self::Project((*id).to_owned()))
            }
            ["", "rpc", "task-runs", id, "asset", _, ..] if !id.is_empty() => {
                Some(Self::TaskRun((*id).to_owned()))
            }
            _ => None,
        }
    }

    /// The URL prefix under which every file of this root is served.
    pub(crate) fn url_prefix(&self) -> String {
        match self {
            Self::Project(id) => format!("/rpc/projects/{id}/asset/"),
            Self::TaskRun(id) => format!("/rpc/task-runs/{id}/asset/"),
            Self::Workspace(root) => format!("/rpc/filesystem/workspace-asset/{root}/"),
        }
    }
}

/// Shared by authentication and the route: a bearer request must not mint a
/// cookie for a root that a later cookie request would be unable to use.
pub(crate) async fn registered_asset_root(
    state: &AppState,
    encoded_root: &str,
) -> Result<PathBuf, ApiError> {
    let decoded = URL_SAFE_NO_PAD
        .decode(encoded_root)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .ok_or_else(|| ApiError::BadRequest("invalid encoded workspace root".into()))?;
    let root = canonical_directory(&decoded).ok_or(ApiError::NotFound)?;
    // Even an explicitly attached filesystem root must never become a cookie scope.
    if root.parent().is_none() {
        return Err(ApiError::NotFound);
    }
    let projects = db::models::ProjectRecord::list_all(state.pool()).await?;
    let config = state.runtime().current_config().await;
    for project in projects {
        if canonical_directory(&project.git_repo_path).as_ref() == Some(&root) {
            return Ok(root);
        }
        let key = format!("files-extra-worktrees-{}", project.id);
        if let Some(value) = config
            .ui_state
            .get(&key)
            .filter(|value| value["version"] == 1)
        {
            if let Some(attached) = value["worktrees"].as_array() {
                if attached.iter().any(|value| {
                    value["absolutePath"]
                        .as_str()
                        .and_then(canonical_directory)
                        .as_ref()
                        == Some(&root)
                }) {
                    return Ok(root);
                }
            }
        }
    }
    let runs: Vec<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT workspace_path, container_ref FROM task_runs WHERE worktree_deleted = 0 AND execution_mode = 'local'",
    ).fetch_all(state.pool()).await?;
    if runs
        .into_iter()
        .flat_map(|(workspace, container)| [workspace, container])
        .flatten()
        .any(|path| canonical_directory(&path).as_ref() == Some(&root))
    {
        return Ok(root);
    }
    Err(ApiError::NotFound)
}

fn canonical_directory(path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    if !path.is_absolute() {
        return None;
    }
    let path = std::fs::canonicalize(path).ok()?;
    path.is_dir().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::AssetRoot;

    #[test]
    fn asset_paths_name_exactly_one_root() {
        for (path, prefix) in [
            (
                "/rpc/projects/project-1/asset/docs/index.html",
                "/rpc/projects/project-1/asset/",
            ),
            (
                "/rpc/projects/project-1/asset/",
                "/rpc/projects/project-1/asset/",
            ),
            (
                "/rpc/task-runs/run-1/asset/index.html",
                "/rpc/task-runs/run-1/asset/",
            ),
            (
                "/rpc/filesystem/workspace-asset/L29wZW5lZA/docs/note.md",
                "/rpc/filesystem/workspace-asset/L29wZW5lZA/",
            ),
        ] {
            assert_eq!(
                AssetRoot::from_asset_path(path).map(|root| root.url_prefix()),
                Some(prefix.to_owned()),
                "{path}"
            );
        }
        for path in [
            "/rpc/filesystem/workspace-file",
            "/rpc/filesystem/workspace-asset/",
            "/rpc/projects/project-1/files",
            "/rpc/projects/project-1/asset",
            "/rpc/projects//asset/index.html",
            "/rpc/preview/capability/index.html",
        ] {
            assert_eq!(AssetRoot::from_asset_path(path), None, "{path}");
        }
    }
}
