//! The worktrees chro made for sessions: how much disk they take and
//! removing the ones no session works in any more.

use std::{collections::HashMap, path::PathBuf};

use axum::{
    extract::{Query, State},
    Json,
};
use server_contract::{
    operator::api::{
        CleanWorktrees, SkippedWorktree, WorktreeList, WorktreeListQuery, WorktreeUse,
        WorktreeView, WorktreesCleaned,
    },
    WorktreeActivity, WorktreeEntryInfo,
};

use super::{V1Result, V1};
use crate::{routes::rpc::developer, AppState};

fn usage(activity: &WorktreeActivity) -> WorktreeUse {
    match activity {
        WorktreeActivity::Active => WorktreeUse::Active,
        WorktreeActivity::Finished => WorktreeUse::Finished,
        WorktreeActivity::Unknown => WorktreeUse::Unowned,
    }
}

fn view(entry: WorktreeEntryInfo, sizes: Option<&HashMap<String, u64>>) -> WorktreeView {
    WorktreeView {
        size_bytes: sizes.and_then(|sizes| sizes.get(&entry.path).copied()),
        usage: usage(&entry.activity),
        path: entry.path,
        name: entry.name,
        project: entry.project,
        modified_at: entry.modified_at,
    }
}

pub(crate) async fn list(
    State(state): State<AppState>,
    Query(query): Query<WorktreeListQuery>,
) -> V1Result<WorktreeList> {
    let info = developer::worktree_entries(&state).await?;
    let sizes = if query.sizes {
        Some(developer::worktree_sizes(&state).await?)
    } else {
        None
    };
    Ok(V1(WorktreeList {
        base_dir: info.base_dir,
        worktrees: info
            .entries
            .into_iter()
            .map(|entry| view(entry, sizes.as_ref().map(|s| &s.sizes)))
            .collect(),
        total_size_bytes: sizes.map(|s| s.total_size_bytes),
    }))
}

// Use the same filesystem identity as the owner lookup (including Windows
// short names). Path comparison still handles mixed separators if absent.
fn identity(path: &str) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path))
}

/// Which of `wanted` (every worktree when empty) may go: only worktrees of
/// this server's sessions that have all ended. One no session here knows is
/// never removed: the worktree directory is shared by every chro profile and
/// server on the machine, so it may be another one's working copy.
fn select(entries: &[WorktreeEntryInfo], wanted: &[String]) -> (Vec<String>, Vec<SkippedWorktree>) {
    let skip = |path: &str, reason: &str| SkippedWorktree {
        path: path.to_string(),
        reason: reason.to_string(),
    };
    let chosen: Vec<Result<&WorktreeEntryInfo, SkippedWorktree>> = if wanted.is_empty() {
        entries.iter().map(Ok).collect()
    } else {
        let by_path: HashMap<_, _> = entries
            .iter()
            .map(|entry| (identity(&entry.path), entry))
            .collect();
        wanted
            .iter()
            .map(|path| {
                by_path
                    .get(&identity(path))
                    .copied()
                    .ok_or_else(|| skip(path, "not a worktree chro made"))
            })
            .collect()
    };
    let mut removable = Vec::new();
    let mut skipped = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for choice in chosen {
        match choice {
            Ok(entry) if !seen.insert(&entry.path) => continue,
            Ok(entry) => match entry.activity {
                WorktreeActivity::Finished => removable.push(entry.path.clone()),
                WorktreeActivity::Active => {
                    skipped.push(skip(&entry.path, "a session still works in it"))
                }
                WorktreeActivity::Unknown => skipped.push(skip(
                    &entry.path,
                    "no session here knows it; it may be another chro profile's",
                )),
            },
            Err(skip) => skipped.push(skip),
        }
    }
    (removable, skipped)
}

pub(crate) async fn clean(
    State(state): State<AppState>,
    Json(body): Json<CleanWorktrees>,
) -> V1Result<WorktreesCleaned> {
    let info = developer::worktree_entries(&state).await?;
    let (candidates, mut skipped) =
        tokio::task::spawn_blocking(move || select(&info.entries, &body.paths))
            .await
            .map_err(|err| crate::ApiError::Internal(err.to_string()))?;
    let mut removable = Vec::new();
    for path in candidates {
        match state
            .runtime()
            .worktree()
            .check_removal_safety(std::path::Path::new(&path))
            .await
        {
            Ok(()) => removable.push(path),
            Err(error) => skipped.push(SkippedWorktree {
                path,
                reason: error.to_string(),
            }),
        }
    }
    if body.dry_run {
        let sizes = developer::worktree_sizes(&state).await?;
        let freed_bytes = removable
            .iter()
            .filter_map(|path| sizes.sizes.get(path))
            .sum();
        return Ok(V1(WorktreesCleaned {
            dry_run: true,
            removed: removable,
            skipped,
            freed_bytes,
        }));
    }
    let outcome =
        developer::remove_worktrees(&state, removable.iter().map(PathBuf::from).collect()).await?;
    skipped.extend(
        removable
            .iter()
            .filter(|path| !outcome.deleted_paths.contains(path))
            .map(|path| SkippedWorktree {
                path: path.clone(),
                reason: "removing it failed; see the server log".into(),
            }),
    );
    Ok(V1(WorktreesCleaned {
        dry_run: false,
        removed: outcome.deleted_paths,
        skipped,
        freed_bytes: outcome.freed_bytes,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, activity: WorktreeActivity) -> WorktreeEntryInfo {
        WorktreeEntryInfo {
            path: path.into(),
            name: path.rsplit('/').next().unwrap().into(),
            modified_at: None,
            project: None,
            activity,
        }
    }

    #[test]
    fn only_worktrees_of_ended_sessions_here_are_selected() {
        let entries = [
            entry("/wt/ch/live", WorktreeActivity::Active),
            entry("/wt/ch/done", WorktreeActivity::Finished),
            entry("/wt/ch/other-profile", WorktreeActivity::Unknown),
        ];
        let (removable, skipped) = select(&entries, &[]);
        assert_eq!(removable, ["/wt/ch/done"]);
        let kept: Vec<_> = skipped.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(kept, ["/wt/ch/live", "/wt/ch/other-profile"]);

        let (removable, skipped) = select(
            &entries,
            &[
                "/wt/ch/live".into(),
                "/wt/ch/done/".into(),
                "/wt/ch/other-profile".into(),
                "/etc".into(),
            ],
        );
        assert_eq!(removable, ["/wt/ch/done"]);
        let reasons: Vec<_> = skipped.iter().map(|s| s.reason.as_str()).collect();
        assert_eq!(
            reasons,
            [
                "a session still works in it",
                "no session here knows it; it may be another chro profile's",
                "not a worktree chro made"
            ]
        );
    }

    #[test]
    fn aliases_select_the_listed_directory_once() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("done");
        std::fs::create_dir(&dir).unwrap();
        let listed = dir.to_string_lossy().into_owned();
        let alias = dir.join("../done").to_string_lossy().into_owned();
        let entries = [entry(&listed, WorktreeActivity::Finished)];
        let (paths, skipped) = select(&entries, &[alias, listed.clone()]);
        assert!(skipped.is_empty());
        assert_eq!(paths, [listed]);
    }

    #[cfg(windows)]
    #[test]
    fn mixed_windows_separators_select_the_listed_path() {
        let listed = r"C:\worktrees\ch\done";
        let entries = [entry(listed, WorktreeActivity::Finished)];
        let (paths, skipped) = select(&entries, &[r"C:\worktrees/ch/./done".into()]);
        assert!(skipped.is_empty());
        assert_eq!(paths, [listed]);
    }

    #[tokio::test]
    async fn a_dry_run_removes_nothing() {
        // The worktree directory is shared by every test of the process, so
        // check what this dry run named, not the whole listing.
        let app = crate::test_support::app().await;
        let project = app.project("dry-run").await;
        let finished = app.task(&project, "finished").await;
        let worktree = app
            .state
            .runtime()
            .worktree()
            .ensure_worktree(
                &project.git_repo_path,
                worktree::EnsureOptions::new(format!("ch/dry-run-{}", finished.id.simple()))
                    .with_owner(finished.id)
                    .create_branch(),
            )
            .await
            .unwrap()
            .path;
        db::models::TaskRecord::update_worktree_state(
            app.pool(),
            finished.id,
            Some(worktree.to_string_lossy().into_owned()),
            false,
            false,
        )
        .await
        .unwrap();
        db::models::TaskRecord::update_status(
            app.pool(),
            finished.id,
            db::types::TaskStatus::Completed,
        )
        .await
        .unwrap();

        let V1(planned) = clean(
            State(app.state.clone()),
            Json(CleanWorktrees {
                paths: vec![worktree.to_string_lossy().into_owned()],
                dry_run: true,
            }),
        )
        .await
        .unwrap();
        assert!(planned.dry_run);
        assert!(planned.skipped.is_empty(), "{:?}", planned.skipped);
        assert_eq!(planned.removed.len(), 1);
        assert_eq!(
            std::fs::canonicalize(&planned.removed[0]).unwrap(),
            std::fs::canonicalize(&worktree).unwrap()
        );
        assert!(worktree.exists(), "a dry run removes nothing");
    }
}
