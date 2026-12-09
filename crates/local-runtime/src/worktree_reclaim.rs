//! When chro may remove a worktree that only archived sessions use, and the
//! removal itself. The archive limit and the archive after a merge both go
//! through here, so they keep the same worktrees.
//!
//! A worktree stays when it holds files that exist nowhere else (uncommitted
//! changes, or Git-ignored files such as `.env`), when git cannot tell whether
//! it does, or when a process is working in it.

use std::path::PathBuf;

use db::models::TaskRecord;
use runtime::Runtime;
use serde::Serialize;
use sysinfo::System;

use crate::{session_processes, LocalRuntime};

/// How many ignored file names a keep reason carries for display.
const IGNORED_FILE_EXAMPLES: usize = 3;

/// Why a worktree chro would have removed was kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum KeepReason {
    /// Staged, modified or untracked files that exist nowhere else.
    UncommittedChanges {
        files: usize,
    },
    /// Git-ignored files (`.env`, local configuration) that exist nowhere
    /// else. `examples` names the first few.
    IgnoredFiles {
        files: usize,
        examples: Vec<String>,
    },
    /// `git status` failed, so uncommitted changes cannot be ruled out.
    GitStatusUnavailable,
    /// Processes working in the worktree, as `name (pid)`.
    ProcessesRunning {
        processes: Vec<String>,
    },
    /// A session that is not archived, or one with a queued or running run,
    /// still uses the worktree.
    InUseBySession,
    RemovalFailed {
        error: String,
    },
}

/// Checks and removes worktrees against the live runtime.
pub(crate) struct WorktreeReclaimer<'a> {
    runtime: &'a LocalRuntime,
    system: System,
}

impl<'a> WorktreeReclaimer<'a> {
    pub(crate) fn new(runtime: &'a LocalRuntime) -> Self {
        Self {
            runtime,
            system: System::new(),
        }
    }

    /// Why the worktree at `path` must stay, or `None` when it may go.
    pub(crate) async fn keep_reason(&mut self, path: &str) -> Option<KeepReason> {
        let worktree = PathBuf::from(path);
        let processes = tokio::task::block_in_place(|| {
            session_processes::processes_using(&mut self.system, &worktree)
        });
        if !processes.is_empty() {
            return Some(KeepReason::ProcessesRunning {
                processes: processes
                    .iter()
                    .map(|process| format!("{} ({})", process.name, process.pid))
                    .collect(),
            });
        }

        let git = self.runtime.git().clone();
        let paths = vec![path.to_string()];
        let checked = tokio::task::spawn_blocking(move || {
            let uncommitted = runtime::count_uncommitted_files(&git, &paths)?;
            if uncommitted > 0 {
                return Some(Err(uncommitted));
            }
            git.ignored_files(&worktree).ok().map(Ok)
        })
        .await
        .ok()
        .flatten();
        match checked {
            None => Some(KeepReason::GitStatusUnavailable),
            Some(Err(files)) => Some(KeepReason::UncommittedChanges { files }),
            Some(Ok(ignored)) if ignored.is_empty() => None,
            Some(Ok(ignored)) => Some(KeepReason::IgnoredFiles {
                files: ignored.len(),
                examples: ignored.into_iter().take(IGNORED_FILE_EXAMPLES).collect(),
            }),
        }
    }

    /// Remove the worktree at `path`, keeping its branch. `Ok(false)` when a
    /// session claimed it back (restored or sent to) and it was left alone.
    pub(crate) async fn remove(&self, path: &str, git_repo_path: &str) -> Result<bool, String> {
        let pool = self.runtime.db().pool().clone();
        let claimed = path.to_string();
        self.runtime
            .worktree()
            .cleanup_worktree_if(path, Some(git_repo_path), || async move {
                // Under the path lock: a session restored or sent to since the
                // check began has claimed the worktree back.
                TaskRecord::archived_worktrees(&pool)
                    .await
                    .is_ok_and(|now| now.iter().any(|archived| archived.path == claimed))
            })
            .await
            .map_err(|err| err.to_string())
    }
}
