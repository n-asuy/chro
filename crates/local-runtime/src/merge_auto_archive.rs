//! Archives a session as soon as its work merges, when the user turned
//! "Auto-archive after PR merge" on.
//!
//! Two things count as a merge: chro's own merge of the session, and the
//! session's pull request moving to merged. chro learns the second from the
//! merge-record API or from a poller that asks `gh` about every pull request
//! it still sees open, about every two minutes and only while there are any.
//!
//! The archive is the ordinary one ([`TaskService::archive_task`]), stamped
//! with [`ArchiveReason::Merged`] so the desktop can say why. Right after it,
//! the session's worktrees go unless they must stay, by the same rules and
//! removal path as the archive limit ([`crate::worktree_reclaim`]). The branch
//! and run logs stay; restoring the session and sending to it rebuilds the
//! worktree from the branch. A session with a queued or running run is left
//! alone.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use crate::TaskService;
use db::{
    models::{ProjectRecord, TaskMerge, TaskRecord, TaskRun},
    types::{ArchiveReason, MergeStatus, TaskStatus},
};
use serde::Deserialize;
use tokio::sync::{Mutex, Notify};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::{housekeeping, worktree_reclaim::WorktreeReclaimer, KeepReason, LocalRuntime};

/// How often open pull requests are checked.
const POLL_INTERVAL: Duration = Duration::from_secs(2 * 60);
/// How long one `gh pr view` may take before it is killed.
const GH_TIMEOUT: Duration = Duration::from_secs(30);

/// What [`MergeAutoArchive::archive_merged`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeArchiveOutcome {
    /// The setting is off; nothing changed.
    Disabled,
    /// The session was already archived; nothing changed.
    AlreadyArchived,
    /// A run of the session is queued or in progress; nothing changed.
    Running,
    /// The session was archived. `removed` lists the worktrees that went,
    /// `kept` the ones that stayed and why.
    Archived {
        removed: Vec<String>,
        kept: Vec<(String, KeepReason)>,
    },
}

/// A pull request's state as its host reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullRequestState {
    Open,
    Merged { merge_commit: Option<String> },
    Closed,
}

/// A pull request opened from a session's branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchPullRequest {
    pub number: i64,
    pub url: String,
    /// The branch it merges into.
    pub base: String,
    pub state: PullRequestState,
}

/// Where chro learns about pull requests.
pub trait PullRequestSource {
    /// The state of the pull request at `url`.
    fn state(
        &self,
        url: &str,
    ) -> impl std::future::Future<Output = Result<PullRequestState, String>> + Send;

    /// Pull requests opened from `branch` in the repository at `repo`, in any
    /// state, newest first.
    fn pull_requests_for_branch(
        &self,
        repo: &Path,
        branch: &str,
    ) -> impl std::future::Future<Output = Result<Vec<BranchPullRequest>, String>> + Send;
}

/// Asks the GitHub CLI (`gh pr view`, `gh pr list --head`), run as a killable
/// subprocess with a timeout.
#[derive(Debug, Clone, Default)]
pub struct GhCli {
    /// The `gh` to run; `None` looks it up on `PATH` for every call, so a
    /// `gh` installed while chro runs is picked up.
    program: Option<PathBuf>,
    /// Arguments that precede every call's own.
    leading: Vec<PathBuf>,
}

impl GhCli {
    /// Runs a stand-in shell script in place of `gh`, through `/bin/sh`.
    /// Executing a just-written script directly fails with ETXTBSY on Linux
    /// while a fork elsewhere in the process still holds it open for writing.
    pub fn stand_in(script: impl Into<PathBuf>) -> Self {
        Self {
            program: Some(PathBuf::from("/bin/sh")),
            leading: vec![script.into()],
        }
    }

    /// Run `gh <args>` in `cwd` and return what it printed. Dropping the
    /// timed-out future drops the child, which kills it.
    async fn run(&self, args: &[&str], cwd: Option<&Path>) -> Result<Vec<u8>, String> {
        let program = match &self.program {
            Some(program) => program.clone(),
            None => executors::shell::resolve_executable_path("gh")
                .await
                .ok_or_else(|| "gh is not installed".to_string())?,
        };
        let label = format!(
            "gh {}",
            args.iter().take(2).copied().collect::<Vec<_>>().join(" ")
        );
        let mut command = process::tokio_command(program);
        command
            .args(&self.leading)
            .args(args)
            .env("GH_PROMPT_DISABLED", "1")
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        let child = command
            .spawn()
            .map_err(|err| format!("could not run gh: {err}"))?;
        let output = tokio::time::timeout(GH_TIMEOUT, child.wait_with_output())
            .await
            .map_err(|_| format!("{label} timed out after {}s", GH_TIMEOUT.as_secs()))?
            .map_err(|err| format!("{label} failed: {err}"))?;
        if !output.status.success() {
            return Err(format!(
                "{label} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(output.stdout)
    }
}

#[derive(Deserialize)]
struct GhPullRequest {
    state: String,
    #[serde(rename = "mergeCommit")]
    merge_commit: Option<GhCommit>,
}

#[derive(Deserialize)]
struct GhCommit {
    oid: String,
}

#[derive(Deserialize)]
struct GhBranchPullRequest {
    number: i64,
    url: String,
    #[serde(rename = "baseRefName")]
    base_ref_name: String,
    #[serde(flatten)]
    status: GhPullRequest,
}

fn pull_request_state(view: GhPullRequest) -> Result<PullRequestState, String> {
    match view.state.as_str() {
        "OPEN" => Ok(PullRequestState::Open),
        "MERGED" => Ok(PullRequestState::Merged {
            merge_commit: view.merge_commit.map(|commit| commit.oid),
        }),
        "CLOSED" => Ok(PullRequestState::Closed),
        other => Err(format!("unknown pull request state {other}")),
    }
}

fn parse_gh_pull_request(stdout: &[u8]) -> Result<PullRequestState, String> {
    let view: GhPullRequest = serde_json::from_slice(stdout)
        .map_err(|err| format!("unexpected gh pr view output: {err}"))?;
    pull_request_state(view)
}

fn parse_gh_pull_request_list(stdout: &[u8]) -> Result<Vec<BranchPullRequest>, String> {
    let list: Vec<GhBranchPullRequest> = serde_json::from_slice(stdout)
        .map_err(|err| format!("unexpected gh pr list output: {err}"))?;
    list.into_iter()
        .map(|pr| {
            Ok(BranchPullRequest {
                number: pr.number,
                url: pr.url,
                base: pr.base_ref_name,
                state: pull_request_state(pr.status)?,
            })
        })
        .collect()
}

impl PullRequestSource for GhCli {
    async fn state(&self, url: &str) -> Result<PullRequestState, String> {
        let stdout = self
            .run(&["pr", "view", url, "--json", "state,mergeCommit"], None)
            .await?;
        parse_gh_pull_request(&stdout)
    }

    async fn pull_requests_for_branch(
        &self,
        repo: &Path,
        branch: &str,
    ) -> Result<Vec<BranchPullRequest>, String> {
        let stdout = self
            .run(
                &[
                    "pr",
                    "list",
                    "--head",
                    branch,
                    "--state",
                    "all",
                    "--json",
                    "number,url,state,baseRefName,mergeCommit",
                ],
                Some(repo),
            )
            .await?;
        parse_gh_pull_request_list(&stdout)
    }
}

/// Handle on the archive after a merge and the pull request poller.
#[derive(Clone, Default)]
pub struct MergeAutoArchive {
    /// Wakes the poller: a pull request record was created.
    wake: Arc<Notify>,
    /// Held for one archive, so a merge seen twice at once archives once.
    archiving: Arc<Mutex<()>>,
}

impl MergeAutoArchive {
    /// A pull request record was created: start polling now if the poller
    /// was idle with none to watch.
    pub fn wake_poller(&self) {
        self.wake.notify_one();
    }

    /// The session's work merged: archive it and remove its worktrees, if
    /// the setting is on and the session is idle.
    pub async fn archive_merged(
        &self,
        runtime: &LocalRuntime,
        task_id: Uuid,
    ) -> anyhow::Result<MergeArchiveOutcome> {
        let _archiving = self.archiving.lock().await;
        if !runtime.config().read().await.auto_archive_after_merge {
            return Ok(MergeArchiveOutcome::Disabled);
        }
        let pool = runtime.db().pool();
        let task = TaskRecord::get(pool, task_id).await?;
        if task.status == TaskStatus::Cancelled {
            return Ok(MergeArchiveOutcome::AlreadyArchived);
        }
        if TaskRecord::has_active_run(pool, task_id).await? {
            return Ok(MergeArchiveOutcome::Running);
        }

        TaskService::new(runtime)
            .archive_task(task_id, ArchiveReason::Merged)
            .await?;
        // Stop what the session's agents left running first, so a dev server
        // it started does not keep the worktree.
        if let Err(err) = runtime.sweep_session_processes().await {
            warn!(%task_id, error = %err, "process sweep before the merge archive failed");
        }

        let (removed, kept) = remove_worktrees(runtime, task_id).await?;
        for path in &removed {
            info!(%task_id, %path, "removed the worktree of a session archived after its merge");
        }
        for (path, reason) in &kept {
            info!(%task_id, %path, ?reason, "kept the worktree of a session archived after its merge");
        }
        Ok(MergeArchiveOutcome::Archived { removed, kept })
    }

    /// After a run of a session ends, look once for a pull request opened
    /// from its branch (an agent may have run `gh pr create`) and track the
    /// newest one chro does not know yet: an open one joins the poller, a
    /// merged one counts as the session's merge. Returns the record created.
    pub async fn discover_pull_request(
        &self,
        runtime: &LocalRuntime,
        run_id: Uuid,
        source: &impl PullRequestSource,
    ) -> anyhow::Result<Option<TaskMerge>> {
        let pool = runtime.db().pool();
        let run = TaskRun::get(pool, run_id).await?;
        let task = TaskRecord::get(pool, run.task_id).await?;
        let Some(branch) = run.branch_name.clone().or(task.branch.clone()) else {
            return Ok(None);
        };
        let project = ProjectRecord::get(pool, task.project_id).await?;
        let repo = run
            .container_ref
            .clone()
            .map(PathBuf::from)
            .filter(|path| path.exists())
            .unwrap_or_else(|| PathBuf::from(&project.git_repo_path));
        if !runtime.git().is_repository(&repo) {
            return Ok(None);
        }
        let found = match source.pull_requests_for_branch(&repo, &branch).await {
            Ok(found) => found,
            Err(error) => {
                // No gh, no GitHub remote, or no network: nothing to track.
                debug!(%run_id, %branch, %error, "could not list the branch's pull requests");
                return Ok(None);
            }
        };
        let Some(newest) = found.into_iter().next() else {
            return Ok(None);
        };
        let known = TaskMerge::find_by_task(pool, task.id).await?;
        if known
            .iter()
            .any(|merge| merge.pr_url.as_deref() == Some(newest.url.as_str()))
        {
            return Ok(None);
        }
        let merge =
            TaskMerge::create_pr(pool, task.id, newest.base, newest.number, newest.url).await?;
        runtime.events().task_changed(task.id).await;
        info!(%run_id, task_id = %task.id, url = ?merge.pr_url, "tracking a pull request opened from the session's branch");
        match newest.state {
            PullRequestState::Open => self.wake_poller(),
            PullRequestState::Merged { merge_commit } => {
                TaskService::new(runtime)
                    .record_pr_status(merge.id, MergeStatus::Merged, merge_commit)
                    .await?;
            }
            PullRequestState::Closed => {
                TaskService::new(runtime)
                    .record_pr_status(merge.id, MergeStatus::Closed, None)
                    .await?;
            }
        }
        Ok(Some(
            TaskMerge::find_by_id(pool, merge.id)
                .await?
                .unwrap_or(merge),
        ))
    }

    /// One poller pass: ask `source` about every open pull request and record
    /// the ones that merged or closed. Returns how many are still open.
    pub async fn poll_pull_requests(
        &self,
        runtime: &LocalRuntime,
        source: &impl PullRequestSource,
    ) -> anyhow::Result<usize> {
        let open = TaskMerge::open_pull_requests(runtime.db().pool()).await?;
        let mut still_open = 0;
        for merge in open {
            let Some(url) = merge.pr_url.as_deref() else {
                continue;
            };
            let (status, merge_commit) = match source.state(url).await {
                Ok(PullRequestState::Open) => {
                    still_open += 1;
                    continue;
                }
                Ok(PullRequestState::Merged { merge_commit }) => {
                    (MergeStatus::Merged, merge_commit)
                }
                Ok(PullRequestState::Closed) => (MergeStatus::Closed, None),
                Err(error) => {
                    still_open += 1;
                    warn!(merge_id = %merge.id, %url, %error, "could not read a pull request's state");
                    continue;
                }
            };
            TaskService::new(runtime)
                .record_pr_status(merge.id, status, merge_commit)
                .await?;
        }
        Ok(still_open)
    }

    /// Poll every [`POLL_INTERVAL`] while there are open pull requests, and
    /// sleep until [`Self::wake_poller`] while there are none.
    pub(crate) fn spawn(&self, runtime: LocalRuntime) {
        let handle = self.clone();
        tokio::spawn(async move {
            let source = GhCli::default();
            loop {
                let open = TaskMerge::open_pull_requests(runtime.db().pool())
                    .await
                    .map(|open| open.len())
                    .unwrap_or(0);
                if open == 0 {
                    handle.wake.notified().await;
                } else {
                    tokio::select! {
                        () = tokio::time::sleep(POLL_INTERVAL) => {}
                        () = handle.wake.notified() => {}
                    }
                }
                if let Err(err) = handle.poll_pull_requests(&runtime, &source).await {
                    warn!(error = %err, "pull request poll failed");
                }
            }
        });
    }
}

/// Remove the worktrees of the archived session `task_id` that may go.
///
/// Only worktrees chro made are candidates, and only while a session still
/// records them. One still used by a session that is not archived, or by one
/// with a queued or running run, stays.
async fn remove_worktrees(
    runtime: &LocalRuntime,
    task_id: Uuid,
) -> anyhow::Result<(Vec<String>, Vec<(String, KeepReason)>)> {
    let pool = runtime.db().pool();
    let archived = TaskRecord::archived_worktrees(pool).await?;
    let own = TaskRecord::get(pool, task_id).await?.worktree_path;
    let used: Vec<String> = TaskRecord::worktree_paths_used_by(pool, task_id)
        .await?
        .into_iter()
        .filter(|path| {
            let path = Path::new(path);
            runtime.worktree().is_within_base_dir(path) && path.exists()
        })
        .collect();

    let mut reclaimer = WorktreeReclaimer::new(runtime);
    let mut removed = Vec::new();
    let mut kept = Vec::new();
    for path in used {
        let Some(worktree) = archived.iter().find(|w| w.path == path) else {
            // Not listed as archived-only: another session still works in the
            // worktree this session records. A path only its past runs used
            // belongs to no one now and is housekeeping's to reclaim.
            if own.as_deref() == Some(path.as_str()) {
                kept.push((path, KeepReason::InUseBySession));
            }
            continue;
        };
        if let Some(reason) = reclaimer.keep_reason(&path).await {
            kept.push((path, reason));
            continue;
        }
        match reclaimer.remove(&path, &worktree.git_repo_path).await {
            Ok(true) => removed.push(path),
            Ok(false) => kept.push((path, KeepReason::InUseBySession)),
            Err(error) => kept.push((path, KeepReason::RemovalFailed { error })),
        }
    }
    if !removed.is_empty() {
        // Flags every session that used a removed worktree, so the next send
        // rebuilds it from the branch.
        housekeeping::reconcile_db_flags(runtime.db(), runtime.events()).await?;
    }
    Ok((removed, kept))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gh_output_maps_to_pull_request_states() {
        assert_eq!(
            parse_gh_pull_request(br#"{"state":"OPEN","mergeCommit":null}"#),
            Ok(PullRequestState::Open)
        );
        assert_eq!(
            parse_gh_pull_request(br#"{"state":"MERGED","mergeCommit":{"oid":"abc123"}}"#),
            Ok(PullRequestState::Merged {
                merge_commit: Some("abc123".into())
            })
        );
        assert_eq!(
            parse_gh_pull_request(br#"{"state":"CLOSED","mergeCommit":null}"#),
            Ok(PullRequestState::Closed)
        );
        assert!(parse_gh_pull_request(b"not json").is_err());
        assert!(parse_gh_pull_request(br#"{"state":"DRAFT"}"#).is_err());
    }

    #[test]
    fn gh_pull_request_list_maps_to_branch_pull_requests() {
        let listed = parse_gh_pull_request_list(
            br#"[{"number":9,"url":"https://github.com/o/r/pull/9","state":"MERGED","baseRefName":"main","mergeCommit":{"oid":"beef"}},
                 {"number":4,"url":"https://github.com/o/r/pull/4","state":"CLOSED","baseRefName":"dev","mergeCommit":null}]"#,
        )
        .unwrap();
        assert_eq!(
            listed,
            vec![
                BranchPullRequest {
                    number: 9,
                    url: "https://github.com/o/r/pull/9".into(),
                    base: "main".into(),
                    state: PullRequestState::Merged {
                        merge_commit: Some("beef".into())
                    },
                },
                BranchPullRequest {
                    number: 4,
                    url: "https://github.com/o/r/pull/4".into(),
                    base: "dev".into(),
                    state: PullRequestState::Closed,
                },
            ]
        );
        assert!(parse_gh_pull_request_list(b"[]").unwrap().is_empty());
    }

    #[cfg(unix)]
    fn fake_gh(dir: &Path, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("gh");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn gh_cli_reads_the_state_a_fake_gh_prints() {
        let dir = tempfile::tempdir().unwrap();
        let gh = fake_gh(
            dir.path(),
            r#"[ "$1 $2 $3" = "pr view https://github.com/o/r/pull/1" ] || exit 3
echo '{"state":"MERGED","mergeCommit":{"oid":"f00d"}}'"#,
        );
        let state = GhCli::stand_in(gh)
            .state("https://github.com/o/r/pull/1")
            .await;
        assert_eq!(
            state,
            Ok(PullRequestState::Merged {
                merge_commit: Some("f00d".into())
            })
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn gh_cli_reports_a_failing_gh() {
        let dir = tempfile::tempdir().unwrap();
        let gh = fake_gh(dir.path(), "echo 'no such pull request' >&2; exit 1");
        let error = GhCli::stand_in(gh).state("url").await.unwrap_err();
        assert!(error.contains("no such pull request"), "{error}");
    }
}
