//! Developer tools: worktree management endpoints, the limit on the disk
//! archived sessions' worktrees take, and the archive after a merge.

use axum::{
    extract::State,
    routing::{get, post, put},
    Json, Router,
};
use local_runtime::ArchivedWorktreeReport;
use runtime::{Runtime, RuntimeError};
use serde::{Deserialize, Serialize};
use server_contract::{
    CleanupWorktreesRequest, CleanupWorktreesResponse, WorktreeActivity, WorktreeEntryInfo,
    WorktreeInfoResponse, WorktreeSizesResponse,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
use tokio::task::spawn_blocking;

use crate::{ApiError, AppState};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/developer/worktree-info", get(get_worktree_info))
        .route("/developer/worktree-sizes", get(get_worktree_sizes))
        .route("/developer/worktree-cleanup", post(cleanup_worktrees))
        .route(
            "/developer/archived-worktrees",
            get(get_archived_worktrees).put(update_archived_worktree_limit),
        )
        .route(
            "/developer/merge-auto-archive",
            put(update_merge_auto_archive),
        )
}

#[derive(Debug, Serialize)]
struct ArchivedWorktreesEnvelope {
    /// GB (1024³ bytes); `0` keeps every archived worktree.
    limit_gb: u32,
    /// Archive a session, and remove its worktree, as soon as it merges.
    auto_archive_after_merge: bool,
    /// The latest pass; `None` until the first one finishes after startup.
    report: Option<ArchivedWorktreeReport>,
}

#[derive(Debug, Deserialize)]
struct UpdateArchivedWorktreeLimitRequest {
    limit_gb: u32,
}

#[derive(Debug, Deserialize)]
struct UpdateMergeAutoArchiveRequest {
    enabled: bool,
}

async fn archived_worktrees_envelope(state: &AppState) -> ArchivedWorktreesEnvelope {
    let config = state.runtime().current_config().await;
    ArchivedWorktreesEnvelope {
        limit_gb: config.archived_worktree_limit_gb,
        auto_archive_after_merge: config.auto_archive_after_merge,
        report: state.runtime().archived_worktree_limit().report().await,
    }
}

async fn get_archived_worktrees(
    State(state): State<AppState>,
) -> Result<Json<ArchivedWorktreesEnvelope>, ApiError> {
    Ok(Json(archived_worktrees_envelope(&state).await))
}

/// Store the limit and run a pass against it now, so lowering it takes
/// effect without waiting for the next scheduled pass. The response carries
/// the previous report; the new one follows when the pass finishes.
async fn update_archived_worktree_limit(
    State(state): State<AppState>,
    Json(payload): Json<UpdateArchivedWorktreeLimitRequest>,
) -> Result<Json<ArchivedWorktreesEnvelope>, ApiError> {
    state
        .runtime()
        .update_config(|config| config.archived_worktree_limit_gb = payload.limit_gb)
        .await?;
    state.runtime().archived_worktree_limit().wake();
    Ok(Json(archived_worktrees_envelope(&state).await))
}

/// Turn the archive after a merge on or off. It applies to merges from now
/// on; sessions that merged earlier stay as they are.
async fn update_merge_auto_archive(
    State(state): State<AppState>,
    Json(payload): Json<UpdateMergeAutoArchiveRequest>,
) -> Result<Json<ArchivedWorktreesEnvelope>, ApiError> {
    state
        .runtime()
        .update_config(|config| config.auto_archive_after_merge = payload.enabled)
        .await?;
    Ok(Json(archived_worktrees_envelope(&state).await))
}

/// List worktree directories without computing their on-disk sizes.
///
/// Enumeration is cheap and returns immediately, so the UI can render the list
/// the moment the developer tab opens. Sizes are resolved separately via
/// [`get_worktree_sizes`] because they require a recursive walk of full
/// repository checkouts (which can hold large `node_modules` / `target` trees)
/// and must not gate the appearance of the list.
async fn get_worktree_info(
    State(state): State<AppState>,
) -> Result<Json<WorktreeInfoResponse>, ApiError> {
    Ok(Json(worktree_entries(&state).await?))
}

/// Every worktree directory chro made, newest first, with the project and
/// whether a session still uses it. No sizes: see [`worktree_sizes`].
pub(crate) async fn worktree_entries(state: &AppState) -> Result<WorktreeInfoResponse, ApiError> {
    let worktree_manager = state.runtime().worktree();
    let base_dir = worktree_manager.base_dir().to_path_buf();
    let owners = fetch_worktree_owners(state.pool()).await?;

    let entries = spawn_blocking(move || {
        let mut entries: Vec<WorktreeEntryInfo> = list_worktree_dirs(&base_dir)
            .into_iter()
            .map(|dir| describe_worktree(dir, &owners))
            .collect();
        entries.sort_by(|a, b| b.modified_at.cmp(&a.modified_at));
        entries
    })
    .await
    .map_err(|e| RuntimeError::Other(anyhow::anyhow!("spawn_blocking error: {}", e)))?;

    Ok(WorktreeInfoResponse {
        base_dir: worktree_manager.base_dir().to_string_lossy().into_owned(),
        entries,
    })
}

/// Compute the on-disk size of every worktree directory.
///
/// This is the expensive half of the listing, split out from
/// [`get_worktree_info`] so it can run after the list is already on screen.
async fn get_worktree_sizes(
    State(state): State<AppState>,
) -> Result<Json<WorktreeSizesResponse>, ApiError> {
    Ok(Json(worktree_sizes(&state).await?))
}

/// The on-disk size of every worktree directory: a recursive walk of each.
pub(crate) async fn worktree_sizes(state: &AppState) -> Result<WorktreeSizesResponse, ApiError> {
    let base_dir = state.runtime().worktree().base_dir().to_path_buf();

    let (sizes, total_size_bytes) = spawn_blocking(move || {
        let mut sizes = HashMap::new();
        let mut total = 0u64;
        for dir in list_worktree_dirs(&base_dir) {
            let size = worktree::disk_usage(&dir.path);
            total += size;
            sizes.insert(dir.path.to_string_lossy().into_owned(), size);
        }
        (sizes, total)
    })
    .await
    .map_err(|e| RuntimeError::Other(anyhow::anyhow!("spawn_blocking error: {}", e)))?;

    Ok(WorktreeSizesResponse {
        sizes,
        total_size_bytes,
    })
}

async fn cleanup_worktrees(
    State(state): State<AppState>,
    Json(payload): Json<CleanupWorktreesRequest>,
) -> Result<Json<CleanupWorktreesResponse>, ApiError> {
    let paths_to_delete: Vec<PathBuf> = match payload.paths {
        Some(paths) if !paths.is_empty() => paths.into_iter().map(PathBuf::from).collect(),
        _ => {
            let base_dir = state.runtime().worktree().base_dir().to_path_buf();
            spawn_blocking(move || {
                list_worktree_dirs(&base_dir)
                    .into_iter()
                    .map(|dir| dir.path)
                    .collect()
            })
            .await
            .map_err(|e| RuntimeError::Other(anyhow::anyhow!("spawn_blocking error: {}", e)))?
        }
    };
    Ok(Json(remove_worktrees(&state, paths_to_delete).await?))
}

/// Remove these worktree directories, skipping any outside the worktree base
/// directory. Each is unregistered from its repository first when chro knows
/// which one it belongs to.
pub(crate) async fn remove_worktrees(
    state: &AppState,
    paths_to_delete: Vec<PathBuf>,
) -> Result<CleanupWorktreesResponse, ApiError> {
    let base_dir_normalized = normalize_path(state.runtime().worktree().base_dir());
    let owners = fetch_worktree_owners(state.pool()).await?;

    let mut deleted_count = 0usize;
    let mut deleted_paths = Vec::new();
    let mut freed_bytes = 0u64;

    for path in paths_to_delete {
        if !is_within_base_dir(&base_dir_normalized, &path) {
            tracing::warn!(path = %path.display(), "Skipping worktree cleanup outside base dir");
            continue;
        }

        let size = spawn_blocking({
            let path = path.clone();
            move || worktree::disk_usage(&path)
        })
        .await
        .unwrap_or(0);

        let normalized_path = normalize_path(&path);
        let repo_path = owners.get(&normalized_path).map(|owner| &owner.repo_path);
        let cleanup_result = state
            .runtime()
            .worktree()
            .cleanup_worktree(&path, repo_path.map(|repo| repo.as_path()))
            .await;

        if cleanup_result.is_ok() {
            deleted_count += 1;
            deleted_paths.push(path.to_string_lossy().into_owned());
            freed_bytes += size;
        } else {
            tracing::warn!(path = %path.display(), "Failed to delete worktree directory");
        }
    }

    Ok(CleanupWorktreesResponse {
        deleted_count,
        deleted_paths,
        freed_bytes,
    })
}

/// A worktree directory discovered under the base dir.
///
/// The base dir holds a two-level `<prefix>/<dir>` layout. Size is deliberately
/// absent here: enumerating directories is cheap, while sizing them is not.
struct WorktreeDir {
    path: PathBuf,
    name: String,
    modified_at: Option<String>,
}

/// Enumerate every worktree directory under `base_dir` (cheap; no recursion
/// into the directories themselves). Shared by the info, sizes, and cleanup
/// paths so the traversal lives in exactly one place.
fn list_worktree_dirs(base_dir: &Path) -> Vec<WorktreeDir> {
    let mut dirs = Vec::new();
    let Ok(read_dir) = std::fs::read_dir(base_dir) else {
        return dirs;
    };
    for prefix_entry in read_dir.flatten() {
        let prefix_path = prefix_entry.path();
        if !prefix_path.is_dir() {
            continue;
        }
        let prefix_name = prefix_entry.file_name().to_string_lossy().into_owned();
        let Ok(worktree_dir) = std::fs::read_dir(&prefix_path) else {
            continue;
        };
        for entry in worktree_dir.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let dir_name = entry.file_name().to_string_lossy().into_owned();
            let modified_at = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .map(|t| {
                    chrono::DateTime::<chrono::Utc>::from(t)
                        .format("%Y-%m-%dT%H:%M:%SZ")
                        .to_string()
                });
            dirs.push(WorktreeDir {
                path,
                name: format!("{}/{}", prefix_name, dir_name),
                modified_at,
            });
        }
    }
    dirs
}

/// The task side of a worktree directory: which repository it belongs to, which
/// project owns it, and whether any task still has work open in it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WorktreeOwner {
    repo_path: PathBuf,
    project: String,
    active: bool,
}

async fn fetch_worktree_owners(
    pool: &sqlx::Pool<sqlx::Sqlite>,
) -> Result<HashMap<PathBuf, WorktreeOwner>, ApiError> {
    let rows = sqlx::query_as::<_, (String, String, String, String)>(
        r#"
        SELECT tr.container_ref AS worktree_path, pr.git_repo_path, pr.name, t.status
        FROM task_runs tr
        JOIN task_records t ON tr.task_id = t.id
        JOIN project_records pr ON t.project_id = pr.id
        WHERE tr.container_ref IS NOT NULL
        UNION ALL
        SELECT t.worktree_path AS worktree_path, pr.git_repo_path, pr.name, t.status
        FROM task_records t
        JOIN project_records pr ON t.project_id = pr.id
        WHERE t.worktree_path IS NOT NULL
        "#,
    )
    .fetch_all(pool)
    .await?;

    Ok(collect_worktree_owners(rows))
}

/// Fold the owner rows into one entry per directory.
///
/// A directory can be claimed by several task records (a task and its runs, or
/// a task that was handed off). It only counts as finished when every claim is
/// finished, so a still-open task never gets its workspace offered for deletion.
fn collect_worktree_owners(
    rows: Vec<(String, String, String, String)>,
) -> HashMap<PathBuf, WorktreeOwner> {
    let mut owners: HashMap<PathBuf, WorktreeOwner> = HashMap::new();
    for (worktree_path, git_repo_path, project, status) in rows {
        let worktree_path = normalize_path(Path::new(&worktree_path));
        let active = status_is_active(&status);
        owners
            .entry(worktree_path)
            .and_modify(|owner| owner.active |= active)
            .or_insert_with(|| WorktreeOwner {
                repo_path: PathBuf::from(&git_repo_path),
                project,
                active,
            });
    }
    owners
}

/// Task statuses that still have work open. Anything unrecognised counts as
/// active so an unknown status never reads as safe to delete.
fn status_is_active(status: &str) -> bool {
    !matches!(status, "completed" | "failed" | "cancelled")
}

fn describe_worktree(
    dir: WorktreeDir,
    owners: &HashMap<PathBuf, WorktreeOwner>,
) -> WorktreeEntryInfo {
    let owner = owners.get(&normalize_path(&dir.path));
    WorktreeEntryInfo {
        path: dir.path.to_string_lossy().into_owned(),
        name: dir.name,
        modified_at: dir.modified_at,
        project: owner.map(|owner| owner.project.clone()),
        activity: match owner {
            None => WorktreeActivity::Unknown,
            Some(owner) if owner.active => WorktreeActivity::Active,
            Some(_) => WorktreeActivity::Finished,
        },
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn is_within_base_dir(base_dir: &Path, candidate: &Path) -> bool {
    normalize_path(candidate).starts_with(base_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(path: &str, status: &str) -> (String, String, String, String) {
        (
            path.to_string(),
            "/repo/chro-gpui".to_string(),
            "chro-gpui".to_string(),
            status.to_string(),
        )
    }

    fn dir(path: &str) -> WorktreeDir {
        WorktreeDir {
            path: PathBuf::from(path),
            name: "ch/abcd-task".to_string(),
            modified_at: None,
        }
    }

    #[test]
    fn a_directory_claimed_only_by_closed_tasks_reads_as_finished() {
        let owners = collect_worktree_owners(vec![
            row("/wt/ch/abcd-task", "cancelled"),
            row("/wt/ch/abcd-task", "completed"),
        ]);
        let entry = describe_worktree(dir("/wt/ch/abcd-task"), &owners);
        assert_eq!(entry.activity, WorktreeActivity::Finished);
        assert_eq!(entry.project.as_deref(), Some("chro-gpui"));
    }

    #[test]
    fn one_open_task_keeps_the_whole_directory_active() {
        let owners = collect_worktree_owners(vec![
            row("/wt/ch/abcd-task", "completed"),
            row("/wt/ch/abcd-task", "in_progress"),
        ]);
        let entry = describe_worktree(dir("/wt/ch/abcd-task"), &owners);
        assert_eq!(entry.activity, WorktreeActivity::Active);
    }

    #[test]
    fn an_unrecognised_status_is_never_reported_as_finished() {
        let owners = collect_worktree_owners(vec![row("/wt/ch/abcd-task", "paused")]);
        let entry = describe_worktree(dir("/wt/ch/abcd-task"), &owners);
        assert_eq!(entry.activity, WorktreeActivity::Active);
    }

    #[test]
    fn a_directory_no_task_claims_stays_unknown() {
        let owners = collect_worktree_owners(vec![row("/wt/ch/abcd-task", "completed")]);
        let entry = describe_worktree(dir("/wt/ch/orphan"), &owners);
        assert_eq!(entry.activity, WorktreeActivity::Unknown);
        assert_eq!(entry.project, None);
    }

    #[test]
    fn cleanup_still_resolves_the_repository_that_owns_the_directory() {
        let owners = collect_worktree_owners(vec![row("/wt/ch/abcd-task", "cancelled")]);
        assert_eq!(
            owners[&PathBuf::from("/wt/ch/abcd-task")].repo_path,
            PathBuf::from("/repo/chro-gpui")
        );
    }
}

#[cfg(test)]
mod archived_worktree_tests {
    use super::*;
    use crate::test_support;

    #[tokio::test]
    async fn the_archived_worktree_limit_defaults_to_100_gb_and_can_be_changed() {
        let app = test_support::app().await;

        let Json(initial) = get_archived_worktrees(State(app.state.clone()))
            .await
            .unwrap();
        assert_eq!(initial.limit_gb, 100);

        let Json(updated) = update_archived_worktree_limit(
            State(app.state.clone()),
            Json(UpdateArchivedWorktreeLimitRequest { limit_gb: 0 }),
        )
        .await
        .unwrap();
        assert_eq!(updated.limit_gb, 0);
        assert_eq!(
            app.state
                .runtime()
                .current_config()
                .await
                .archived_worktree_limit_bytes(),
            None,
            "0 keeps every archived worktree"
        );
    }

    #[tokio::test]
    async fn the_archive_after_a_merge_is_off_by_default_and_can_be_turned_on() {
        let app = test_support::app().await;

        let Json(initial) = get_archived_worktrees(State(app.state.clone()))
            .await
            .unwrap();
        assert!(!initial.auto_archive_after_merge);

        let Json(updated) = update_merge_auto_archive(
            State(app.state.clone()),
            Json(UpdateMergeAutoArchiveRequest { enabled: true }),
        )
        .await
        .unwrap();
        assert!(updated.auto_archive_after_merge);
        assert!(
            app.state
                .runtime()
                .current_config()
                .await
                .auto_archive_after_merge
        );
    }
}
