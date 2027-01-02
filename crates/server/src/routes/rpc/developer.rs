//! Developer tools: worktree management endpoints, the limit on the disk
//! archived sessions' worktrees take, and the archive after a merge.

use axum::{
    extract::State,
    routing::{get, post, put},
    Json, Router,
};
pub(crate) use server_contract::{
    ArchivedWorktreesEnvelope, UpdateArchivedWorktreeLimitRequest, UpdateMergeAutoArchiveRequest,
};

use local_runtime::RuntimeError;

use server_contract::{
    CleanupWorktreesRequest, CleanupWorktreesResponse, WorktreeActivity, WorktreeEntryInfo,
    WorktreeInfoResponse, WorktreeSizesResponse,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant, SystemTime},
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

async fn archived_worktrees_envelope(
    state: &AppState,
) -> Result<ArchivedWorktreesEnvelope, ApiError> {
    let config = state.runtime().current_config().await;
    Ok(ArchivedWorktreesEnvelope {
        limit_gb: config.archived_worktree_limit_gb,
        auto_archive_after_merge: config.auto_archive_after_merge,
        report: super::wire::response(state.runtime().archived_worktree_limit().report().await)?,
    })
}

async fn get_archived_worktrees(
    State(state): State<AppState>,
) -> Result<Json<ArchivedWorktreesEnvelope>, ApiError> {
    Ok(Json(archived_worktrees_envelope(&state).await?))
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
    Ok(Json(archived_worktrees_envelope(&state).await?))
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
    Ok(Json(archived_worktrees_envelope(&state).await?))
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
    let (base, owners) = fetch_worktree_owners(state.pool(), base_dir.clone()).await?;

    let entries = spawn_blocking(move || {
        let mut entries: Vec<WorktreeEntryInfo> = list_worktree_dirs(&base_dir)
            .into_iter()
            .map(|dir| describe_worktree(dir, &owners, &base))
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

struct CachedSize {
    modified: SystemTime,
    git_modified: Option<SystemTime>,
    measured: Instant,
    bytes: u64,
}

type SizeSlot = Arc<Mutex<Option<CachedSize>>>;
static SIZES: LazyLock<Mutex<HashMap<PathBuf, SizeSlot>>> = LazyLock::new(Mutex::default);
// Coalesce overlapping requests and bound disk concurrency across windows.
static SCAN: Mutex<()> = Mutex::new(());

fn directory_size(key: &Path, active: bool, modified: Option<SystemTime>) -> u64 {
    let Some(modified) = modified else {
        return worktree::disk_usage(key);
    };
    let slot = {
        let mut sizes = SIZES.lock().unwrap();
        if sizes.len() >= 8192 && !sizes.contains_key(key) {
            sizes.retain(|_, slot| Arc::strong_count(slot) > 1);
        }
        sizes.entry(key.to_owned()).or_default().clone()
    };
    // Never hold the map lock across I/O. Removing the slot on deletion
    // also detaches any concurrent measurement from future lookups.
    let mut cached = slot.lock().unwrap();
    let git_modified = key
        .join(".git")
        .symlink_metadata()
        .and_then(|m| m.modified())
        .ok();
    if let Some(hit) = cached.as_ref() {
        if hit.modified == modified
            && hit.git_modified == git_modified
            && (!active || hit.measured.elapsed() < Duration::from_secs(15))
        {
            return hit.bytes;
        }
    }
    let bytes = worktree::disk_usage(key);
    *cached = Some(CachedSize {
        modified,
        git_modified,
        measured: Instant::now(),
        bytes,
    });
    bytes
}

pub(crate) async fn worktree_sizes(state: &AppState) -> Result<WorktreeSizesResponse, ApiError> {
    let base_dir = state.runtime().worktree().base_dir().to_path_buf();
    let (base, owners) = fetch_worktree_owners(state.pool(), base_dir.clone()).await?;
    let (sizes, total_size_bytes) = spawn_blocking(move || {
        let _scan = SCAN.lock().unwrap();
        let dirs = list_worktree_dirs(&base_dir);
        let queue = Mutex::new(dirs.iter());
        let sizes = Mutex::new(HashMap::with_capacity(dirs.len()));
        std::thread::scope(|scope| {
            for _ in 0..dirs.len().min(6) {
                scope.spawn(|| loop {
                    let Some(dir) = queue.lock().unwrap().next() else {
                        break;
                    };
                    let key = base.key(&dir.path);
                    let active = owners.get(&key).is_some_and(|owner| owner.active);
                    // Preserve disk_usage's no-follow behavior for a linked checkout.
                    let bytes = if dir.path.is_symlink() {
                        worktree::disk_usage(&dir.path)
                    } else {
                        directory_size(&key, active, dir.modified_at)
                    };
                    sizes
                        .lock()
                        .unwrap()
                        .insert(dir.path.to_string_lossy().into_owned(), bytes);
                });
            }
        });
        let sizes = sizes.into_inner().unwrap();
        let total = sizes.values().sum();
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
    let base = state.runtime().worktree().base_dir().to_path_buf();
    let (base, owners) = fetch_worktree_owners(state.pool(), base).await?;
    let base_dir_normalized = base.canonical;

    let mut deleted_count = 0usize;
    let mut deleted_paths = Vec::new();
    let mut freed_bytes = 0u64;

    for path in paths_to_delete {
        let normalized_path = spawn_blocking({
            let path = path.clone();
            move || normalize_path(&path)
        })
        .await
        .map_err(|err| RuntimeError::Other(anyhow::anyhow!("path worker failed: {err}")))?;
        if normalized_path == base_dir_normalized
            || !normalized_path.starts_with(&base_dir_normalized)
        {
            tracing::warn!(path = %path.display(), "Skipping worktree cleanup outside base dir");
            continue;
        }

        // The profile-local registry is the authority. Unknown directories
        // may belong to another server; active owners are never bulk targets.
        let Some(owner) = owners.get(&normalized_path).filter(|owner| !owner.active) else {
            continue;
        };

        let size = spawn_blocking({
            let key = normalized_path.clone();
            move || directory_size(&key, false, key.metadata().and_then(|m| m.modified()).ok())
        })
        .await
        .unwrap_or(0);

        let repo_path = &owner.repo_path;
        let cleanup_result = state
            .runtime()
            .worktree()
            .cleanup_worktree(&path, Some(repo_path))
            .await;

        if cleanup_result.is_ok() {
            SIZES.lock().unwrap().remove(&normalized_path);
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
    modified_at: Option<SystemTime>,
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
            let Ok(metadata) = path.metadata() else {
                continue;
            };
            if !metadata.is_dir() {
                continue;
            }
            let dir_name = entry.file_name().to_string_lossy().into_owned();
            let modified_at = metadata.modified().ok();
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

struct WorktreeBase {
    original: PathBuf,
    canonical: PathBuf,
}

impl WorktreeBase {
    fn new(original: PathBuf) -> Self {
        Self {
            canonical: normalize_path(&original),
            original,
        }
    }

    fn key(&self, path: &Path) -> PathBuf {
        // Windows canonicalization also expands short names and resolves junctions.
        if !cfg!(windows) {
            if let Ok(relative) = path
                .strip_prefix(&self.original)
                .or_else(|_| path.strip_prefix(&self.canonical))
            {
                use std::path::Component::Normal;
                let mut parts = relative.components();
                if let (Some(Normal(prefix)), Some(Normal(_)), None) =
                    (parts.next(), parts.next(), parts.next())
                {
                    if self
                        .canonical
                        .join(prefix)
                        .symlink_metadata()
                        .is_ok_and(|m| m.is_dir())
                        && path.symlink_metadata().is_ok_and(|m| m.is_dir())
                    {
                        return self.canonical.join(relative);
                    }
                }
            }
        }
        normalize_path(path)
    }
}

async fn fetch_worktree_owners(
    pool: &sqlx::Pool<sqlx::Sqlite>,
    base: PathBuf,
) -> Result<(WorktreeBase, HashMap<PathBuf, WorktreeOwner>), ApiError> {
    let rows = sqlx::query_as::<_, (String, String, String, String)>(
        r#"
        SELECT w.path, w.git_repo_path, pr.name,
               CASE WHEN EXISTS(SELECT 1 FROM task_runs r WHERE r.task_id = t.id AND r.status IN ('pending', 'running'))
                    OR w.state IN ('creating', 'deleting') THEN 'running' ELSE COALESCE(t.status, 'completed') END
        FROM worktrees w
        JOIN worktree_sessions u ON u.worktree_id = w.id
        JOIN task_records t ON t.id = u.task_id
        JOIN project_records pr ON pr.git_repo_path = w.git_repo_path
        WHERE w.state != 'deleted' AND w.path IS NOT NULL
        "#,
    )
    .fetch_all(pool)
    .await?;

    spawn_blocking(move || {
        let base = WorktreeBase::new(base);
        let owners = collect_worktree_owners(&base, rows);
        (base, owners)
    })
    .await
    .map_err(|err| RuntimeError::Other(anyhow::anyhow!("owner path worker failed: {err}")).into())
}

/// Fold the owner rows into one entry per directory.
///
/// A directory can be claimed by several task records (a task and its runs, or
/// a task that was handed off). It only counts as finished when every claim is
/// finished, so a still-open task never gets its workspace offered for deletion.
fn collect_worktree_owners(
    base: &WorktreeBase,
    rows: Vec<(String, String, String, String)>,
) -> HashMap<PathBuf, WorktreeOwner> {
    let mut owners: HashMap<PathBuf, WorktreeOwner> = HashMap::new();
    for (worktree_path, git_repo_path, project, status) in rows {
        let worktree_path = base.key(Path::new(&worktree_path));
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
    base: &WorktreeBase,
) -> WorktreeEntryInfo {
    let owner = owners.get(&base.key(&dir.path));
    WorktreeEntryInfo {
        path: dir.path.to_string_lossy().into_owned(),
        name: dir.name,
        modified_at: dir.modified_at.map(|t| {
            chrono::DateTime::<chrono::Utc>::from(t)
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string()
        }),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_edits_reuse_sizes_until_active_expiry_or_stamp_change() {
        let tmp = tempfile::tempdir().unwrap();
        let key = tmp.path();
        std::fs::create_dir(key.join("nested")).unwrap();
        let stamp = Some(SystemTime::now());
        let before = directory_size(key, true, stamp);
        std::fs::write(key.join("nested/file"), vec![1; 16384]).unwrap();
        assert_eq!(directory_size(key, true, stamp), before);
        let slot = SIZES.lock().unwrap()[key].clone();
        slot.lock().unwrap().as_mut().unwrap().measured -= Duration::from_secs(16);
        assert_eq!(directory_size(key, false, stamp), before);
        let after = directory_size(key, true, stamp);
        assert!(after > before);
        std::fs::remove_file(key.join("nested/file")).unwrap();
        assert_eq!(
            directory_size(key, false, Some(SystemTime::UNIX_EPOCH)),
            before
        );
        SIZES.lock().unwrap().remove(key);
    }

    #[cfg(unix)]
    #[test]
    fn aliases_and_symlink_prefixes_resolve_to_real_owners() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("base/ch/task")).unwrap();
        std::os::unix::fs::symlink(root.join("base"), root.join("alias")).unwrap();
        std::os::unix::fs::symlink(root.join("base/ch"), root.join("base/link")).unwrap();
        let base = WorktreeBase::new(root.join("alias"));
        let expected = root.join("base/ch/task").canonicalize().unwrap();
        for path in ["alias/ch/task", "alias/link/task", "base/ch/task"] {
            assert_eq!(base.key(&root.join(path)), expected);
        }
    }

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
        let base = WorktreeBase::new("/wt".into());
        let owners = collect_worktree_owners(
            &base,
            vec![
                row("/wt/ch/abcd-task", "cancelled"),
                row("/wt/ch/abcd-task", "completed"),
            ],
        );
        let entry = describe_worktree(dir("/wt/ch/abcd-task"), &owners, &base);
        assert_eq!(entry.activity, WorktreeActivity::Finished);
        assert_eq!(entry.project.as_deref(), Some("chro-gpui"));
    }

    #[test]
    fn one_open_task_keeps_the_whole_directory_active() {
        let base = WorktreeBase::new("/wt".into());
        let owners = collect_worktree_owners(
            &base,
            vec![
                row("/wt/ch/abcd-task", "completed"),
                row("/wt/ch/abcd-task", "in_progress"),
            ],
        );
        let entry = describe_worktree(dir("/wt/ch/abcd-task"), &owners, &base);
        assert_eq!(entry.activity, WorktreeActivity::Active);
    }

    #[test]
    fn an_unrecognised_status_is_never_reported_as_finished() {
        let base = WorktreeBase::new("/wt".into());
        let owners = collect_worktree_owners(&base, vec![row("/wt/ch/abcd-task", "paused")]);
        let entry = describe_worktree(dir("/wt/ch/abcd-task"), &owners, &base);
        assert_eq!(entry.activity, WorktreeActivity::Active);
    }

    #[test]
    fn a_directory_no_task_claims_stays_unknown() {
        let base = WorktreeBase::new("/wt".into());
        let owners = collect_worktree_owners(&base, vec![row("/wt/ch/abcd-task", "completed")]);
        let entry = describe_worktree(dir("/wt/ch/orphan"), &owners, &base);
        assert_eq!(entry.activity, WorktreeActivity::Unknown);
        assert_eq!(entry.project, None);
    }

    #[test]
    fn cleanup_still_resolves_the_repository_that_owns_the_directory() {
        let base = WorktreeBase::new("/wt".into());
        let owners = collect_worktree_owners(&base, vec![row("/wt/ch/abcd-task", "cancelled")]);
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
    async fn cleanup_reports_cached_size_and_evicts_the_deleted_checkout() {
        let app = test_support::app().await;
        let project = app.project("cached").await;
        let task = app.task(&project, "finished").await;
        let path = app
            .state
            .runtime()
            .worktree()
            .ensure_worktree(
                &project.git_repo_path,
                worktree::EnsureOptions::new(format!("ch/cached-{}", task.id))
                    .with_owner(task.id)
                    .create_branch(),
            )
            .await
            .unwrap()
            .path;
        db::models::TaskRecord::update_status(
            app.pool(),
            task.id,
            db::types::TaskStatus::Completed,
        )
        .await
        .unwrap();
        let key = path.canonicalize().unwrap();
        let size = directory_size(&key, false, path.metadata().unwrap().modified().ok());
        let result = remove_worktrees(&app.state, vec![path.clone()])
            .await
            .unwrap();
        assert_eq!(result.deleted_count, 1);
        assert_eq!(result.freed_bytes, size);
        assert!(!path.exists());
        assert!(!SIZES.lock().unwrap().contains_key(&key));
    }

    #[tokio::test]
    async fn cleanup_refuses_unknown_and_active_worktrees() {
        let app = test_support::app().await;
        let project = app.project("protected").await;
        let task = app.task(&project, "active").await;
        for known in [false, true] {
            let path = app
                .state
                .runtime()
                .worktree()
                .base_dir()
                .join("ch")
                .join(format!("protected-{}-{known}", task.id));
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("private.txt"), "only copy").unwrap();
            if known {
                db::models::TaskRecord::update_worktree_state(
                    app.pool(),
                    task.id,
                    Some(path.to_string_lossy().into_owned()),
                    false,
                    false,
                )
                .await
                .unwrap();
            }
            let Json(result) = cleanup_worktrees(
                State(app.state.clone()),
                Json(CleanupWorktreesRequest {
                    paths: Some(vec![path.to_string_lossy().into_owned()]),
                }),
            )
            .await
            .unwrap();
            assert!(result.deleted_paths.is_empty());
            assert!(path.join("private.txt").exists());
            std::fs::remove_dir_all(&path).unwrap();
        }
    }

    #[tokio::test]
    async fn bulk_cleanup_keeps_active_clean_checkouts_and_unknown_directories() {
        let app = test_support::app().await;
        let project = app.project("bulk").await;
        let task = app.task(&project, "active").await;
        let manager = app.state.runtime().worktree();
        let active = manager
            .ensure_worktree(
                &project.git_repo_path,
                worktree::EnsureOptions::new(format!("ch/bulk-{}", task.id))
                    .with_owner(task.id)
                    .create_branch(),
            )
            .await
            .unwrap()
            .path;
        let unknown = manager
            .base_dir()
            .join("ch")
            .join(format!("unknown-{}", task.id));
        std::fs::create_dir_all(&unknown).unwrap();
        std::fs::write(unknown.join("private.txt"), "only copy").unwrap();
        let Json(result) = cleanup_worktrees(
            State(app.state.clone()),
            Json(CleanupWorktreesRequest { paths: None }),
        )
        .await
        .unwrap();
        assert!(result.deleted_paths.is_empty());
        assert!(active.join(".git").exists());
        assert!(unknown.join("private.txt").exists());
        test_support::git(
            std::path::Path::new(&project.git_repo_path),
            &["worktree", "remove", active.to_str().unwrap()],
        );
        std::fs::remove_dir_all(&unknown).unwrap();
    }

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
