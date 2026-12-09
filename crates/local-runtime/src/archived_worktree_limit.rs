//! Keeps the disk that archived sessions' worktrees take under a limit.
//!
//! Archiving keeps a session's worktree so the session comes back as it was,
//! and the 72-hour reclaim skips it. Unbounded, those worktrees pile up: a
//! day of agent work in a large repository is hundreds of GB. A periodic pass
//! totals the worktrees only archived sessions use and, while the total is
//! over the configured limit, removes them oldest archive first until it is
//! back under. The branch always stays; restoring the session and sending to
//! it rebuilds the worktree from the branch.
//!
//! A worktree is kept (and still counted) by the rules in
//! [`crate::worktree_reclaim`]. Each pass leaves a report saying which were
//! removed and why the others were kept.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use chrono::{DateTime, Utc};
use db::models::{ArchivedWorktree, TaskRecord};
use runtime::Runtime;
use serde::Serialize;
use tokio::sync::{Mutex, Notify, RwLock};
use tracing::{info, warn};

pub use crate::worktree_reclaim::KeepReason;
use crate::{housekeeping, worktree_reclaim::WorktreeReclaimer, LocalRuntime};

const INTERVAL: Duration = Duration::from_secs(30 * 60);

/// An archived worktree with its measured size.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ArchivedWorktreeUsage {
    pub path: String,
    #[serde(skip)]
    pub git_repo_path: String,
    pub archived_at: DateTime<Utc>,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KeptWorktree {
    #[serde(flatten)]
    pub worktree: ArchivedWorktreeUsage,
    pub reason: KeepReason,
}

/// What one pass found and did.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ArchivedWorktreeReport {
    pub checked_at: DateTime<Utc>,
    /// `None` when there is no limit.
    pub limit_bytes: Option<u64>,
    /// Size of the archived worktrees left after the pass.
    pub total_bytes: u64,
    /// How many archived worktrees are left.
    pub worktree_count: usize,
    pub removed: Vec<ArchivedWorktreeUsage>,
    /// Worktrees the pass wanted to remove but kept, oldest archive first.
    pub kept: Vec<KeptWorktree>,
}

/// The side effects the limit needs, apart from the policy.
pub(crate) trait Reclaimer {
    /// Why `worktree` must stay, or `None` when it may go.
    async fn keep_reason(&mut self, worktree: &ArchivedWorktreeUsage) -> Option<KeepReason>;
    /// Remove `worktree`. `Ok(false)` when it turned out to be in use again
    /// (its session was restored) and was left alone.
    async fn remove(&mut self, worktree: &ArchivedWorktreeUsage) -> Result<bool, String>;
}

/// The result of [`enforce`].
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Enforcement {
    pub total_bytes: u64,
    pub remaining: usize,
    pub removed: Vec<ArchivedWorktreeUsage>,
    pub kept: Vec<KeptWorktree>,
}

/// Remove archived worktrees, oldest archive first (`worktrees` is in that
/// order), until their total is at most `limit`. A worktree that must stay
/// still counts toward the total, so the total can end above the limit.
pub(crate) async fn enforce(
    worktrees: Vec<ArchivedWorktreeUsage>,
    limit: Option<u64>,
    reclaimer: &mut impl Reclaimer,
) -> Enforcement {
    let mut outcome = Enforcement {
        total_bytes: worktrees.iter().map(|w| w.size_bytes).sum(),
        remaining: worktrees.len(),
        ..Enforcement::default()
    };
    let Some(limit) = limit else {
        return outcome;
    };
    for worktree in worktrees {
        if outcome.total_bytes <= limit {
            break;
        }
        if let Some(reason) = reclaimer.keep_reason(&worktree).await {
            outcome.kept.push(KeptWorktree { worktree, reason });
            continue;
        }
        match reclaimer.remove(&worktree).await {
            Ok(removed) => {
                outcome.total_bytes -= worktree.size_bytes;
                outcome.remaining -= 1;
                if removed {
                    outcome.removed.push(worktree);
                }
            }
            Err(error) => outcome.kept.push(KeptWorktree {
                worktree,
                reason: KeepReason::RemovalFailed { error },
            }),
        }
    }
    outcome
}

/// Handle on the archive limit: runs passes and keeps the latest report.
#[derive(Clone, Default)]
pub struct ArchivedWorktreeLimit {
    wake: Arc<Notify>,
    report: Arc<RwLock<Option<ArchivedWorktreeReport>>>,
    /// Held for a whole pass, so passes never overlap.
    sizes: Arc<Mutex<SizeCache>>,
}

impl ArchivedWorktreeLimit {
    /// Run a scheduled pass now (after the limit changed) instead of at the
    /// next interval.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// The latest pass's report; `None` until the first pass finishes.
    pub async fn report(&self) -> Option<ArchivedWorktreeReport> {
        self.report.read().await.clone()
    }

    /// Run one pass against `limit_bytes` (`None`: no limit) and keep its
    /// report.
    pub async fn run(
        &self,
        runtime: &LocalRuntime,
        limit_bytes: Option<u64>,
    ) -> anyhow::Result<ArchivedWorktreeReport> {
        let mut sizes = self.sizes.lock().await;
        let pass = run_pass(runtime, limit_bytes, &mut sizes).await?;
        *self.report.write().await = Some(pass.clone());
        Ok(pass)
    }

    /// Pass at startup, every [`INTERVAL`], and on [`Self::wake`], against
    /// the configured limit.
    pub(crate) fn spawn(&self, runtime: LocalRuntime) {
        let limit = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(INTERVAL);
            loop {
                tokio::select! {
                    _ = interval.tick() => {}
                    () = limit.wake.notified() => {}
                }
                let limit_bytes = runtime
                    .config()
                    .read()
                    .await
                    .archived_worktree_limit_bytes();
                if let Err(err) = limit.run(&runtime, limit_bytes).await {
                    warn!(error = %err, "archived worktree limit pass failed");
                }
            }
        });
    }
}

/// Sizes of archived worktrees, keyed by path and archive time. Nothing
/// writes into an archived worktree, so its size holds until the session is
/// restored, and archiving it again gives it a new key.
#[derive(Default)]
pub(crate) struct SizeCache(HashMap<(String, DateTime<Utc>), u64>);

impl SizeCache {
    async fn measure(&mut self, worktrees: Vec<ArchivedWorktree>) -> Vec<ArchivedWorktreeUsage> {
        let mut fresh = HashMap::with_capacity(worktrees.len());
        let mut measured = Vec::with_capacity(worktrees.len());
        for worktree in worktrees {
            let key = (worktree.path.clone(), worktree.archived_at);
            let size_bytes = match self.0.get(&key) {
                Some(size) => *size,
                None => {
                    let path = PathBuf::from(&worktree.path);
                    tokio::task::spawn_blocking(move || worktree::disk_usage(&path))
                        .await
                        .unwrap_or(0)
                }
            };
            fresh.insert(key, size_bytes);
            measured.push(ArchivedWorktreeUsage {
                path: worktree.path,
                git_repo_path: worktree.git_repo_path,
                archived_at: worktree.archived_at,
                size_bytes,
            });
        }
        self.0 = fresh;
        measured
    }
}

/// One pass of the limit against the live runtime.
async fn run_pass(
    runtime: &LocalRuntime,
    limit: Option<u64>,
    sizes: &mut SizeCache,
) -> anyhow::Result<ArchivedWorktreeReport> {
    let archived = TaskRecord::archived_worktrees(runtime.db().pool())
        .await?
        .into_iter()
        // Project roots and chat folders are recorded like worktrees but are
        // not chro's to remove.
        .filter(|worktree| {
            runtime
                .worktree()
                .is_within_base_dir(Path::new(&worktree.path))
        })
        .collect();
    let worktrees = sizes.measure(archived).await;

    let mut reclaimer = WorktreeReclaimer::new(runtime);
    let outcome = enforce(worktrees, limit, &mut reclaimer).await;

    for worktree in &outcome.removed {
        info!(
            path = %worktree.path,
            size_bytes = worktree.size_bytes,
            archived_at = %worktree.archived_at,
            "removed an archived worktree over the archive limit"
        );
    }
    for kept in &outcome.kept {
        warn!(
            path = %kept.worktree.path,
            size_bytes = kept.worktree.size_bytes,
            reason = ?kept.reason,
            "kept an archived worktree over the archive limit"
        );
    }
    if !outcome.removed.is_empty() {
        // Flags every session that used a removed worktree, so the next send
        // rebuilds it from the branch.
        housekeeping::reconcile_db_flags(runtime.db()).await?;
    }

    Ok(ArchivedWorktreeReport {
        checked_at: Utc::now(),
        limit_bytes: limit,
        total_bytes: outcome.total_bytes,
        worktree_count: outcome.remaining,
        removed: outcome.removed,
        kept: outcome.kept,
    })
}

impl Reclaimer for WorktreeReclaimer<'_> {
    async fn keep_reason(&mut self, worktree: &ArchivedWorktreeUsage) -> Option<KeepReason> {
        WorktreeReclaimer::keep_reason(self, &worktree.path).await
    }

    async fn remove(&mut self, worktree: &ArchivedWorktreeUsage) -> Result<bool, String> {
        WorktreeReclaimer::remove(self, &worktree.path, &worktree.git_repo_path).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn worktree(name: &str, gb: u64) -> ArchivedWorktreeUsage {
        ArchivedWorktreeUsage {
            path: format!("/wt/{name}"),
            git_repo_path: "/repo".into(),
            archived_at: Utc::now(),
            size_bytes: gb * GB,
        }
    }

    const GB: u64 = 1024 * 1024 * 1024;

    /// Records what the policy asked for and answers from fixed tables.
    #[derive(Default)]
    struct Recorder {
        keep: HashMap<String, KeepReason>,
        fail: HashMap<String, String>,
        restored: Vec<String>,
        checked: Vec<String>,
        removed: Vec<String>,
    }

    impl Reclaimer for Recorder {
        async fn keep_reason(&mut self, worktree: &ArchivedWorktreeUsage) -> Option<KeepReason> {
            self.checked.push(worktree.path.clone());
            self.keep.get(&worktree.path).cloned()
        }

        async fn remove(&mut self, worktree: &ArchivedWorktreeUsage) -> Result<bool, String> {
            if let Some(error) = self.fail.get(&worktree.path) {
                return Err(error.clone());
            }
            if self.restored.contains(&worktree.path) {
                return Ok(false);
            }
            self.removed.push(worktree.path.clone());
            Ok(true)
        }
    }

    fn paths(worktrees: &[ArchivedWorktreeUsage]) -> Vec<&str> {
        worktrees.iter().map(|w| w.path.as_str()).collect()
    }

    #[tokio::test]
    async fn under_the_limit_nothing_is_checked_or_removed() {
        let mut recorder = Recorder::default();
        let outcome = enforce(
            vec![worktree("a", 40), worktree("b", 60)],
            Some(100 * GB),
            &mut recorder,
        )
        .await;

        assert_eq!(outcome.total_bytes, 100 * GB);
        assert_eq!(outcome.remaining, 2);
        assert!(recorder.checked.is_empty());
        assert!(recorder.removed.is_empty());
    }

    #[tokio::test]
    async fn over_the_limit_the_oldest_go_until_it_fits() {
        let mut recorder = Recorder::default();
        let outcome = enforce(
            vec![
                worktree("oldest", 30),
                worktree("older", 30),
                worktree("newest", 60),
            ],
            Some(70 * GB),
            &mut recorder,
        )
        .await;

        assert_eq!(recorder.removed, vec!["/wt/oldest", "/wt/older"]);
        assert_eq!(paths(&outcome.removed), vec!["/wt/oldest", "/wt/older"]);
        assert_eq!(outcome.total_bytes, 60 * GB);
        assert_eq!(outcome.remaining, 1);
        assert!(outcome.kept.is_empty());
    }

    #[tokio::test]
    async fn a_worktree_that_must_stay_is_skipped_but_still_counted() {
        let mut recorder = Recorder {
            keep: HashMap::from([(
                "/wt/dirty".to_string(),
                KeepReason::UncommittedChanges { files: 3 },
            )]),
            ..Recorder::default()
        };
        let outcome = enforce(
            vec![
                worktree("dirty", 50),
                worktree("clean", 50),
                worktree("newest", 50),
            ],
            Some(100 * GB),
            &mut recorder,
        )
        .await;

        assert_eq!(recorder.removed, vec!["/wt/clean"]);
        assert_eq!(outcome.total_bytes, 100 * GB);
        assert_eq!(outcome.kept.len(), 1);
        assert_eq!(outcome.kept[0].worktree.path, "/wt/dirty");
        assert_eq!(
            outcome.kept[0].reason,
            KeepReason::UncommittedChanges { files: 3 }
        );
    }

    #[tokio::test]
    async fn when_everything_must_stay_the_total_stays_over_the_limit() {
        let busy = KeepReason::ProcessesRunning {
            processes: vec!["node (42)".into()],
        };
        let mut recorder = Recorder {
            keep: HashMap::from([
                ("/wt/a".to_string(), busy.clone()),
                ("/wt/b".to_string(), KeepReason::GitStatusUnavailable),
            ]),
            ..Recorder::default()
        };
        let outcome = enforce(
            vec![worktree("a", 80), worktree("b", 80)],
            Some(100 * GB),
            &mut recorder,
        )
        .await;

        assert!(recorder.removed.is_empty());
        assert_eq!(outcome.total_bytes, 160 * GB);
        assert_eq!(outcome.kept.len(), 2);
    }

    #[tokio::test]
    async fn a_failed_removal_is_kept_with_its_error_and_the_next_is_tried() {
        let mut recorder = Recorder {
            fail: HashMap::from([("/wt/stuck".to_string(), "permission denied".to_string())]),
            ..Recorder::default()
        };
        let outcome = enforce(
            vec![
                worktree("stuck", 50),
                worktree("next", 50),
                worktree("newest", 50),
            ],
            Some(100 * GB),
            &mut recorder,
        )
        .await;

        assert_eq!(recorder.removed, vec!["/wt/next"]);
        assert_eq!(
            outcome.kept[0].reason,
            KeepReason::RemovalFailed {
                error: "permission denied".into()
            }
        );
    }

    /// A worktree whose session was restored mid-pass is no longer archived:
    /// it leaves the total without being reported as removed.
    #[tokio::test]
    async fn a_worktree_restored_mid_pass_leaves_the_total_unremoved() {
        let mut recorder = Recorder {
            restored: vec!["/wt/restored".to_string()],
            ..Recorder::default()
        };
        let outcome = enforce(
            vec![worktree("restored", 50), worktree("newest", 60)],
            Some(100 * GB),
            &mut recorder,
        )
        .await;

        assert!(recorder.removed.is_empty());
        assert!(outcome.removed.is_empty());
        assert!(outcome.kept.is_empty());
        assert_eq!(outcome.total_bytes, 60 * GB);
        assert_eq!(outcome.remaining, 1);
    }

    #[tokio::test]
    async fn without_a_limit_nothing_is_removed() {
        let mut recorder = Recorder::default();
        let outcome = enforce(vec![worktree("a", 500)], None, &mut recorder).await;

        assert!(recorder.checked.is_empty());
        assert_eq!(outcome.total_bytes, 500 * GB);
    }
}
