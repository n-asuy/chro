pub use log_types::{
    compute_line_change_counts, create_unified_diff, create_unified_diff_hunk, Diff, DiffChangeKind,
};

use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, RwLock,
    },
    time::Duration,
};

use filesystem::{WorktreeEvent, WorktreeSubscription};
use futures::StreamExt;
use git::{CommitId, DiffTarget, GitService, GitServiceError};
use log_types::LogEntry;
use thiserror::Error;
use tokio::{
    sync::{broadcast, mpsc},
    task::JoinHandle,
};
use tokio_stream::wrappers::ReceiverStream;

const MAX_CUMULATIVE_DIFF_BYTES: usize = 16 * 1024 * 1024;
const DIFF_STREAM_CHANNEL_CAPACITY: usize = 1024;

/// How often to re-check for an in-progress rebase to finish, and the ceiling on
/// how long to keep checking before giving up on the forced full recompute.
const REBASE_SETTLE_POLL: Duration = Duration::from_millis(500);
const REBASE_SETTLE_MAX_POLLS: u32 = 40; // 40 * 500ms = 20s ceiling

#[derive(Debug, Error)]
pub enum DiffStreamError {
    #[error(transparent)]
    Git(#[from] GitServiceError),
}

/// Closes a diff stream's initial snapshot: an empty JSON Patch.
///
/// Snapshot contract: a snapshot stream always sends a first message, even
/// when the snapshot has no entries, so a client can tell "loaded, no
/// changes" from "nothing has arrived yet" (which it must otherwise treat as a
/// stalled connection and reconnect forever). An empty patch is a no-op for
/// any RFC 6902 consumer, so it is also sent after a non-empty snapshot to
/// mark the initial set as complete.
pub fn snapshot_complete() -> LogEntry {
    LogEntry::JsonPatch(serde_json::json!([]))
}

/// Whether `entry` is the [`snapshot_complete`] marker.
pub fn is_snapshot_complete(entry: &LogEntry) -> bool {
    matches!(entry, LogEntry::JsonPatch(value) if value.as_array().is_some_and(Vec::is_empty))
}

/// Pure session baseline policy, separate from revision and ancestry I/O.
#[derive(Debug, PartialEq, Eq)]
pub enum DiffBase<'a> {
    Session(&'a str),
    Branch,
}
pub fn resolve_session_base(
    first_run_before_head: Option<&str>,
    is_ancestor: bool,
) -> DiffBase<'_> {
    match first_run_before_head.filter(|value| !value.is_empty()) {
        Some(value) if is_ancestor => DiffBase::Session(value),
        _ => DiffBase::Branch,
    }
}

/// Where a diff stream's base commit comes from. The base is resolved on every
/// recompute (not frozen at stream creation) so that history rewrites in the
/// worktree — most importantly a rebase onto a moved target — re-anchor the
/// diff instead of leaking the base branch's own commits into the run's diff.
#[derive(Clone)]
pub enum BaseSource {
    /// A fixed commit, used for runs with no branch/target (e.g. non-git
    /// projects): the worktree HEAD captured once at stream creation.
    Fixed(CommitId),
    /// A session baseline is revalidated after history rewrites.
    Session {
        worktree: PathBuf,
        before: String,
        branch: Box<BaseSource>,
    },
    /// The live merge-base of `branch` against `target`, recomputed each pass
    /// from the project repo. Mirrors three-dot `target...branch` semantics and
    /// follows the branch tip after a rebase.
    MergeBase {
        repo_path: PathBuf,
        branch: String,
        target: String,
    },
}

impl BaseSource {
    pub fn resolve(&self, git_service: &GitService) -> Result<CommitId, GitServiceError> {
        match self {
            BaseSource::Fixed(commit) => Ok(*commit),
            BaseSource::Session {
                worktree,
                before,
                branch,
            } => {
                let commit = git_service.ancestor_commit(worktree, before);
                match resolve_session_base(Some(before), commit.is_some()) {
                    DiffBase::Session(_) => Ok(commit.expect("validated ancestor")),
                    DiffBase::Branch => branch.resolve(git_service),
                }
            }
            BaseSource::MergeBase {
                repo_path,
                branch,
                target,
            } => git_service.get_base_commit(repo_path, branch, target),
        }
    }

    /// Only a live merge-base can be contaminated by a mid-rebase tree, so the
    /// rebase gate is scoped to that variant.
    fn is_merge_base(&self) -> bool {
        matches!(
            self,
            BaseSource::MergeBase { .. } | BaseSource::Session { .. }
        )
    }
}

pub struct DiffStreamHandle {
    stream: futures::stream::BoxStream<'static, Result<LogEntry, io::Error>>,
    producer: JoinHandle<()>,
    #[cfg(test)]
    completed_passes: mpsc::UnboundedReceiver<()>,
}

impl futures::Stream for DiffStreamHandle {
    type Item = Result<LogEntry, io::Error>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::pin::Pin::new(&mut self.stream).poll_next(cx)
    }
}

impl Drop for DiffStreamHandle {
    fn drop(&mut self) {
        self.producer.abort();
    }
}

#[cfg(test)]
struct PassCompletion(mpsc::UnboundedSender<()>);

#[cfg(test)]
impl Drop for PassCompletion {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

/// Whether a pass's messages reached the consumer.
enum Delivery {
    Delivered,
    /// The consumer is gone; the producer stops.
    Closed,
}

/// The stream's single producer. It sends the initial snapshot, then every
/// later update, in order, through one bounded channel whose receiver the
/// consumer already holds, so a large snapshot is paced by the consumer
/// instead of stalling before the stream is handed out.
struct DiffProducer {
    git_service: GitService,
    worktree_path: PathBuf,
    base: BaseSource,
    /// Last base the client's diff was computed against. When a recompute
    /// resolves a different base (e.g. after a rebase), every file's diff can
    /// change, so the recompute is upgraded to a full pass. Set by the
    /// snapshot.
    last_base: Option<CommitId>,
    cumulative_bytes: Arc<AtomicUsize>,
    full_sent_paths: Arc<RwLock<HashSet<String>>>,
    /// Diff keys currently present in the client document. Lets a full recompute
    /// emit `remove` for paths that no longer differ from the (possibly moved)
    /// base, which the per-path change list cannot see.
    reported_paths: Arc<RwLock<HashSet<String>>>,
    stats_only: bool,
    tx: mpsc::Sender<Result<LogEntry, io::Error>>,
    #[cfg(test)]
    completed_passes: mpsc::UnboundedSender<()>,
}

/// An in-progress rebase being waited out: when to look again and how many
/// more looks remain.
struct RebaseWait {
    next_poll: tokio::time::Instant,
    polls_left: u32,
}

impl DiffProducer {
    /// Wait for the watcher, read the snapshot, then apply every change the
    /// watcher reports. Changes made while the snapshot was read are queued
    /// on the subscription and replayed by the loop.
    async fn run(mut self, mut events: WorktreeSubscription) {
        if events.ready().await.is_err() {
            tracing::warn!(
                worktree = %self.worktree_path.display(),
                "diff stream has no live watcher; serving its snapshot only"
            );
        }
        if matches!(self.send_snapshot().await, Delivery::Closed) {
            return;
        }

        let mut rebase: Option<RebaseWait> = None;
        loop {
            let poll_at = rebase.as_ref().map(|wait| wait.next_poll);
            let changed_paths = tokio::select! {
                received = events.recv() => match received {
                    Ok(batch) => {
                        if batch.iter().any(WorktreeEvent::is_resync) {
                            Vec::new()
                        } else if batch.is_empty() {
                            continue;
                        } else {
                            batch.iter().map(|event| event.relative_path.clone()).collect()
                        }
                    }
                    // Fell behind the watcher; recompute the full diff so the
                    // client never observes a stale tree.
                    Err(broadcast::error::RecvError::Lagged(_)) => Vec::new(),
                    Err(broadcast::error::RecvError::Closed) => return,
                },
                () = tokio::time::sleep_until(poll_at.unwrap_or_else(tokio::time::Instant::now)),
                    if poll_at.is_some() =>
                {
                    // Git may clear its rebase metadata without a trailing
                    // file event, so the settled diff is recomputed here.
                    let wait = rebase.take().expect("polled only while waiting");
                    if self.rebase_in_progress().await {
                        if wait.polls_left > 1 {
                            rebase = Some(RebaseWait {
                                next_poll: tokio::time::Instant::now() + REBASE_SETTLE_POLL,
                                polls_left: wait.polls_left - 1,
                            });
                        }
                        continue;
                    }
                    Vec::new()
                }
            };
            match self.handle_change(changed_paths).await {
                Pass::Sent(Delivery::Delivered) => {}
                Pass::Sent(Delivery::Closed) => return,
                Pass::RebaseInProgress => {
                    rebase.get_or_insert_with(|| RebaseWait {
                        next_poll: tokio::time::Instant::now() + REBASE_SETTLE_POLL,
                        polls_left: REBASE_SETTLE_MAX_POLLS,
                    });
                }
            }
        }
    }

    /// The initial diff against the resolved base, closed by
    /// [`snapshot_complete`].
    async fn send_snapshot(&mut self) -> Delivery {
        #[cfg(test)]
        let _completion = PassCompletion(self.completed_passes.clone());
        let resolved = {
            let git_service = self.git_service.clone();
            let base = self.base.clone();
            tokio::task::spawn_blocking(move || base.resolve(&git_service)).await
        };
        let base_commit = match resolved {
            Ok(Ok(commit)) => commit,
            Ok(Err(err)) => return self.fail(err.to_string()).await,
            Err(err) => return self.fail(err.to_string()).await,
        };
        self.last_base = Some(base_commit);
        match self.diff_pass(base_commit, Vec::new(), true).await {
            Ok(mut messages) => {
                messages.push(snapshot_complete());
                self.send(messages).await
            }
            Err(message) => self.fail(message).await,
        }
    }

    /// Recompute and stream diffs for the given changed paths. An empty list
    /// forces a full recompute (used when the event stream lagged, the watcher
    /// asked for a resync, or a rebase settled).
    async fn handle_change(&mut self, changed_paths: Vec<String>) -> Pass {
        #[cfg(test)]
        let _completion = PassCompletion(self.completed_passes.clone());
        // A live merge-base recomputed against a half-rebased worktree would
        // momentarily show the base branch's commits as the run's changes.
        if self.base.is_merge_base() && self.rebase_in_progress().await {
            return Pass::RebaseInProgress;
        }

        // Resolve the base for this pass. On failure keep the last known base so
        // a transient git error degrades to a stale-but-consistent diff rather
        // than killing the stream.
        let resolved = {
            let git_service = self.git_service.clone();
            let base = self.base.clone();
            tokio::task::spawn_blocking(move || base.resolve(&git_service))
                .await
                .ok()
                .and_then(Result::ok)
        };
        let Some(base_commit) = resolved.or(self.last_base) else {
            return Pass::Sent(self.fail("diff base could not be resolved".into()).await);
        };

        // A moved base invalidates every path, so force a full recompute.
        let base_moved = self
            .last_base
            .is_none_or(|last| last.as_oid() != base_commit.as_oid());
        self.last_base = Some(base_commit);
        let full_recompute = base_moved || changed_paths.is_empty();
        let paths = if full_recompute {
            Vec::new()
        } else {
            changed_paths
        };
        match self.diff_pass(base_commit, paths, full_recompute).await {
            Ok(messages) => Pass::Sent(self.send(messages).await),
            Err(message) => Pass::Sent(self.fail(message).await),
        }
    }

    async fn diff_pass(
        &self,
        base_commit: CommitId,
        paths: Vec<String>,
        full_recompute: bool,
    ) -> Result<Vec<LogEntry>, String> {
        let git_service = self.git_service.clone();
        let worktree_path = self.worktree_path.clone();
        let cumulative = self.cumulative_bytes.clone();
        let full_sent = self.full_sent_paths.clone();
        let reported = self.reported_paths.clone();
        let stats_only = self.stats_only;
        match tokio::task::spawn_blocking(move || {
            process_file_changes(
                &git_service,
                &worktree_path,
                &base_commit,
                &paths,
                full_recompute,
                &cumulative,
                &full_sent,
                &reported,
                stats_only,
            )
        })
        .await
        {
            Ok(Ok(messages)) => Ok(messages),
            Ok(Err(err)) => Err(err.to_string()),
            Err(join_err) => Err(format!("diff processing task join error: {join_err}")),
        }
    }

    async fn rebase_in_progress(&self) -> bool {
        let git = self.git_service.clone();
        let worktree = self.worktree_path.clone();
        tokio::task::spawn_blocking(move || git.is_rebase_in_progress(&worktree).unwrap_or(false))
            .await
            .unwrap_or(false)
    }

    async fn send(&self, messages: Vec<LogEntry>) -> Delivery {
        for message in messages {
            if self.tx.send(Ok(message)).await.is_err() {
                return Delivery::Closed;
            }
        }
        Delivery::Delivered
    }

    /// Report a failed pass and end the stream.
    async fn fail(&self, message: String) -> Delivery {
        tracing::error!(worktree = %self.worktree_path.display(), "diff stream failed: {message}");
        let _ = self.tx.send(Err(io::Error::other(message))).await;
        Delivery::Closed
    }
}

enum Pass {
    Sent(Delivery),
    RebaseInProgress,
}

/// Open a live diff stream for `worktree_path` against `base`. Returns at
/// once; the snapshot (closed by [`snapshot_complete`]) and every later
/// update arrive on the returned stream, in order. A failure to compute the
/// snapshot arrives as the stream's error item.
pub fn create(
    git_service: GitService,
    worktree_path: PathBuf,
    base: BaseSource,
    stats_only: bool,
    events: WorktreeSubscription,
) -> DiffStreamHandle {
    let (tx, rx) = mpsc::channel::<Result<LogEntry, io::Error>>(DIFF_STREAM_CHANNEL_CAPACITY);
    #[cfg(test)]
    let (completed_passes, passes) = mpsc::unbounded_channel();
    let producer = DiffProducer {
        git_service,
        worktree_path,
        base,
        last_base: None,
        cumulative_bytes: Arc::new(AtomicUsize::new(0)),
        full_sent_paths: Arc::new(RwLock::new(HashSet::new())),
        reported_paths: Arc::new(RwLock::new(HashSet::new())),
        stats_only,
        tx,
        #[cfg(test)]
        completed_passes,
    };
    DiffStreamHandle {
        stream: ReceiverStream::new(rx).boxed(),
        producer: tokio::spawn(producer.run(events)),
        #[cfg(test)]
        completed_passes: passes,
    }
}

fn diff_to_entry(diff: Diff) -> LogEntry {
    let key = diff
        .path_key()
        .map(|p| p.to_string())
        .unwrap_or_else(|| "unknown".into());
    let patch = serde_json::json!([{
        "op": "add",
        "path": format!("/diffs/{}", escape_json_pointer_segment(&key)),
        "value": { "type": "DIFF", "content": diff }
    }]);
    LogEntry::JsonPatch(patch)
}

fn remove_diff_entry(path: &str) -> LogEntry {
    let patch = serde_json::json!([{
        "op": "remove",
        "path": format!("/diffs/{}", escape_json_pointer_segment(path)),
    }]);
    LogEntry::JsonPatch(patch)
}

fn escape_json_pointer_segment(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

pub fn apply_stream_omit_policy(diff: &mut Diff, sent_bytes: &Arc<AtomicUsize>, stats_only: bool) {
    if stats_only {
        diff.old_content = None;
        diff.new_content = None;
        diff.content_omitted = true;
        return;
    }

    let mut size = 0usize;
    if let Some(ref s) = diff.old_content {
        size += s.len();
    }
    if let Some(ref s) = diff.new_content {
        size += s.len();
    }

    if size == 0 {
        return;
    }

    let mut current = sent_bytes.load(Ordering::Relaxed);
    let reserved = loop {
        let Some(next) = current
            .checked_add(size)
            .filter(|next| *next <= MAX_CUMULATIVE_DIFF_BYTES)
        else {
            break Err(current);
        };
        match sent_bytes.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed)
        {
            Ok(previous) => break Ok(previous),
            Err(observed) => current = observed,
        }
    };
    if reserved.is_err() {
        diff.old_content = None;
        diff.new_content = None;
        diff.content_omitted = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn process_file_changes(
    git_service: &GitService,
    worktree_path: &Path,
    base_commit: &CommitId,
    changed_paths: &[String],
    full_recompute: bool,
    cumulative_bytes: &Arc<AtomicUsize>,
    full_sent_paths: &Arc<RwLock<HashSet<String>>>,
    reported_paths: &Arc<RwLock<HashSet<String>>>,
    stats_only: bool,
) -> Result<Vec<LogEntry>, DiffStreamError> {
    // A full recompute diffs the whole worktree (no path filter); a partial pass
    // filters to the changed paths reported by the watcher.
    let filter: Vec<&str> = changed_paths.iter().map(|s| s.as_str()).collect();
    let diffs = git_service.get_diffs(
        DiffTarget::Worktree {
            worktree_path,
            base_commit: *base_commit,
        },
        if full_recompute { None } else { Some(&filter) },
    )?;

    let mut messages = Vec::new();
    let mut files_with_diffs = HashSet::new();

    for mut diff in diffs.into_iter() {
        let key = match diff.path_key().map(|p| p.to_string()) {
            Some(path) => path,
            None => continue,
        };
        files_with_diffs.insert(key.clone());
        apply_stream_omit_policy(&mut diff, cumulative_bytes, stats_only);
        if diff.content_omitted {
            if full_sent_paths.read().unwrap().contains(&key) {
                continue;
            }
        } else {
            full_sent_paths.write().unwrap().insert(key.clone());
        }
        reported_paths.write().unwrap().insert(key.clone());
        messages.push(diff_to_entry(diff));
    }

    // Emit removals for paths that no longer differ from the base. A partial
    // pass can only speak to the paths it was asked about; a full pass (lag
    // recovery or a moved base) reconciles against every previously reported
    // path, since files can silently drop out of the diff when the base moves.
    let stale: Vec<String> = if full_recompute {
        reported_paths
            .read()
            .unwrap()
            .iter()
            .filter(|path| !files_with_diffs.contains(*path))
            .cloned()
            .collect()
    } else {
        changed_paths
            .iter()
            .filter(|path| !files_with_diffs.contains(*path))
            .cloned()
            .collect()
    };
    if !stale.is_empty() {
        let mut reported = reported_paths.write().unwrap();
        for path in stale {
            reported.remove(&path);
            full_sent_paths.write().unwrap().remove(&path);
            messages.push(remove_diff_entry(&path));
        }
    }

    Ok(messages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use filesystem::{Readiness, WorktreeEventBatch, WorktreeFeed};
    use std::sync::Arc as StdArc;

    /// A feed whose watcher is already live, and a subscription on it.
    fn live_feed() -> (WorktreeFeed, WorktreeSubscription) {
        let feed = WorktreeFeed::new();
        let subscription = feed.subscribe();
        feed.set_readiness(Readiness::Live);
        (feed, subscription)
    }

    #[test]
    fn session_baseline_policy() {
        assert_eq!(
            resolve_session_base(Some("first"), true),
            DiffBase::Session("first")
        );
        assert_eq!(resolve_session_base(None, true), DiffBase::Branch);
        assert_eq!(
            resolve_session_base(Some("not-ancestor"), false),
            DiffBase::Branch
        );
        assert_eq!(
            resolve_session_base(Some("missing"), false),
            DiffBase::Branch
        );
    }

    fn inline_diff(content: &str) -> Diff {
        Diff {
            change: DiffChangeKind::Modified,
            old_path: Some("file.txt".into()),
            new_path: Some("file.txt".into()),
            old_content: Some(content.into()),
            new_content: None,
            content_omitted: false,
            additions: None,
            deletions: None,
            is_binary: false,
            content_signature: None,
        }
    }

    #[test]
    fn stream_omits_content_that_would_exceed_budget() {
        let sent = Arc::new(AtomicUsize::new(MAX_CUMULATIVE_DIFF_BYTES - 2));
        let mut diff = inline_diff("more");
        apply_stream_omit_policy(&mut diff, &sent, false);
        assert!(diff.content_omitted);
        assert!(diff.old_content.is_none());
        assert_eq!(sent.load(Ordering::Relaxed), MAX_CUMULATIVE_DIFF_BYTES - 2);
    }

    #[test]
    fn concurrent_stream_reservations_do_not_overrun_the_budget() {
        let sent = Arc::new(AtomicUsize::new(MAX_CUMULATIVE_DIFF_BYTES - 7));
        std::thread::scope(|scope| {
            let attempts: Vec<_> = (0..16)
                .map(|_| {
                    let sent = sent.clone();
                    scope.spawn(move || {
                        let mut diff = inline_diff("x");
                        apply_stream_omit_policy(&mut diff, &sent, false);
                        usize::from(!diff.content_omitted)
                    })
                })
                .collect();
            assert_eq!(
                attempts
                    .into_iter()
                    .map(|thread| thread.join().unwrap())
                    .sum::<usize>(),
                7
            );
        });
        assert_eq!(sent.load(Ordering::Relaxed), MAX_CUMULATIVE_DIFF_BYTES);
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = process::std_command("git")
            .current_dir(dir)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    fn write(dir: &Path, name: &str, contents: &str) {
        std::fs::write(dir.join(name), contents).unwrap();
    }

    /// A repo with an initial commit on `main` and a `feature` branch checked
    /// out, both authored through the git CLI so rebase in tests has an identity.
    fn init_project(dir: &Path) {
        git(dir, &["init", "-q"]);
        git(dir, &["config", "user.email", "t@example.com"]);
        git(dir, &["config", "user.name", "Test"]);
        write(dir, "base.txt", "base\n");
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "-m", "base"]);
        git(dir, &["branch", "-M", "main"]);
        git(dir, &["checkout", "-q", "-b", "feature"]);
    }

    fn empty_reported() -> Arc<RwLock<HashSet<String>>> {
        Arc::new(RwLock::new(HashSet::new()))
    }

    fn diff_keys(messages: &[LogEntry]) -> Vec<(String, String)> {
        // Returns (op, key) pairs for /diffs/<key> patch operations.
        let mut out = Vec::new();
        for msg in messages {
            if let LogEntry::JsonPatch(value) = msg {
                if let Some(ops) = value.as_array() {
                    for op in ops {
                        let (Some(kind), Some(path)) = (
                            op.get("op").and_then(|v| v.as_str()),
                            op.get("path").and_then(|v| v.as_str()),
                        ) else {
                            continue;
                        };
                        if let Some(key) = path.strip_prefix("/diffs/") {
                            out.push((kind.to_string(), key.to_string()));
                        }
                    }
                }
            }
        }
        out
    }

    /// A full recompute must emit `remove` for every previously reported path
    /// that no longer differs from the base — not just paths in the change list.
    /// This is the lag-recovery / moved-base reconciliation the old code missed.
    #[test]
    fn full_recompute_removes_reverted_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        init_project(dir);
        let git_service = GitService::new();
        let base = git_service.get_base_commit(dir, "feature", "main").unwrap();

        // Two uncommitted changes vs the base.
        write(dir, "base.txt", "changed\n");
        write(dir, "new.txt", "added\n");

        let cumulative = Arc::new(AtomicUsize::new(0));
        let full_sent = empty_reported();
        let reported = empty_reported();

        let first = process_file_changes(
            &git_service,
            dir,
            &base,
            &[],
            true,
            &cumulative,
            &full_sent,
            &reported,
            false,
        )
        .unwrap();
        let adds: HashSet<String> = diff_keys(&first)
            .into_iter()
            .filter(|(op, _)| op == "add")
            .map(|(_, k)| k)
            .collect();
        assert!(adds.contains("base.txt") && adds.contains("new.txt"));
        assert_eq!(reported.read().unwrap().len(), 2);

        // Revert both back to the base state on disk.
        write(dir, "base.txt", "base\n");
        std::fs::remove_file(dir.join("new.txt")).unwrap();

        let second = process_file_changes(
            &git_service,
            dir,
            &base,
            &[],
            true,
            &cumulative,
            &full_sent,
            &reported,
            false,
        )
        .unwrap();
        let removes: HashSet<String> = diff_keys(&second)
            .into_iter()
            .filter(|(op, _)| op == "remove")
            .map(|(_, k)| k)
            .collect();
        assert!(
            removes.contains("base.txt") && removes.contains("new.txt"),
            "full recompute must remove both reverted paths, got {removes:?}"
        );
        assert!(reported.read().unwrap().is_empty());
    }

    /// A partial pass only speaks to the paths it was asked about, leaving other
    /// reported diffs untouched.
    #[test]
    fn partial_pass_removes_only_requested_path() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        init_project(dir);
        let git_service = GitService::new();
        let base = git_service.get_base_commit(dir, "feature", "main").unwrap();

        write(dir, "base.txt", "changed\n");
        write(dir, "new.txt", "added\n");
        let cumulative = Arc::new(AtomicUsize::new(0));
        let full_sent = empty_reported();
        let reported = empty_reported();
        process_file_changes(
            &git_service,
            dir,
            &base,
            &[],
            true,
            &cumulative,
            &full_sent,
            &reported,
            false,
        )
        .unwrap();

        // Revert only base.txt; a partial pass scoped to it removes only it.
        write(dir, "base.txt", "base\n");
        let msgs = process_file_changes(
            &git_service,
            dir,
            &base,
            &["base.txt".to_string()],
            false,
            &cumulative,
            &full_sent,
            &reported,
            false,
        )
        .unwrap();
        let removes: Vec<String> = diff_keys(&msgs)
            .into_iter()
            .filter(|(op, _)| op == "remove")
            .map(|(_, k)| k)
            .collect();
        assert_eq!(removes, vec!["base.txt".to_string()]);
        assert!(reported.read().unwrap().contains("new.txt"));
    }

    /// Fold a stream of add/remove patches into the current set of diff keys.
    async fn collect_diff_set(handle: &mut DiffStreamHandle) -> HashSet<String> {
        let mut set = HashSet::new();
        for entry in collect_messages(handle).await {
            apply_diff_entry(&mut set, entry);
        }
        set
    }

    fn apply_diff_entry(set: &mut HashSet<String>, entry: LogEntry) {
        for (kind, key) in diff_keys(&[entry]) {
            match kind.as_str() {
                "add" | "replace" => {
                    set.insert(key);
                }
                "remove" => {
                    set.remove(&key);
                }
                _ => {}
            }
        }
    }

    /// The headline regression: after a rebase onto a moved target, the run's
    /// diff must not include the target branch's own commits. A frozen base
    /// (the pre-fix behaviour) would show `main.txt` as the run's change.
    #[tokio::test]
    async fn rebase_does_not_contaminate_diff() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        init_project(&dir);

        // The run's own change, committed on feature.
        write(&dir, "feature.txt", "feature work\n");
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", "feature work"]);

        let (feed, events) = live_feed();
        let mut handle = create(
            GitService::new(),
            dir.clone(),
            BaseSource::MergeBase {
                repo_path: dir.clone(),
                branch: "feature".to_string(),
                target: "main".to_string(),
            },
            false,
            events,
        );

        let initial = collect_diff_set(&mut handle).await;
        assert!(
            initial.contains("feature.txt") && !initial.contains("main.txt"),
            "initial diff should be just the run's change, got {initial:?}"
        );

        // The target advances with its own commit, then the run rebases onto it.
        git(&dir, &["checkout", "-q", "main"]);
        write(&dir, "main.txt", "target work\n");
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", "target work"]);
        git(&dir, &["checkout", "-q", "feature"]);
        git(&dir, &["rebase", "-q", "main"]);

        // A file event triggers a recompute; the base is re-resolved live.
        let batch: WorktreeEventBatch = StdArc::new(vec![filesystem::WorktreeEvent {
            kind: filesystem::WorktreeEventKind::Modified,
            relative_path: "feature.txt".to_string(),
            is_dir: false,
        }]);
        feed.publish(batch);

        let after = collect_diff_set(&mut handle).await;
        assert!(
            after.contains("feature.txt"),
            "run's change must survive the rebase, got {after:?}"
        );
        assert!(
            !after.contains("main.txt"),
            "target branch commit must not leak into the run's diff, got {after:?}"
        );
    }

    /// While a rebase is in progress the stream must not recompute (a live
    /// merge-base against a half-rebased tree would leak), and once the rebase
    /// metadata clears, the settle poller must deliver a full recompute even
    /// with no further file events.
    #[tokio::test]
    async fn rebase_gate_skips_then_settles() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        init_project(&dir);

        let (feed, events) = live_feed();
        let mut handle = create(
            GitService::new(),
            dir.clone(),
            BaseSource::MergeBase {
                repo_path: dir.clone(),
                branch: "feature".to_string(),
                target: "main".to_string(),
            },
            false,
            events,
        );
        assert!(collect_diff_set(&mut handle).await.is_empty());

        // Simulate an in-progress rebase the way Git marks it, then make a
        // change that would normally stream a diff.
        std::fs::create_dir(dir.join(".git/rebase-merge")).unwrap();
        write(&dir, "gated.txt", "written mid-rebase\n");
        let batch: WorktreeEventBatch = StdArc::new(vec![filesystem::WorktreeEvent {
            kind: filesystem::WorktreeEventKind::Created,
            relative_path: "gated.txt".to_string(),
            is_dir: false,
        }]);
        feed.publish(batch);

        let during = collect_diff_set(&mut handle).await;
        assert!(
            during.is_empty(),
            "no diff may stream while the rebase is in progress, got {during:?}"
        );

        // Rebase finishes; no further file events arrive. The settle poller
        // (500ms cadence) must force the full recompute on its own.
        std::fs::remove_dir(dir.join(".git/rebase-merge")).unwrap();
        let settled = tokio::time::timeout(Duration::from_secs(5), async {
            let mut settled = HashSet::new();
            while let Some(entry) = handle.next().await {
                apply_diff_entry(&mut settled, entry.expect("settled diff entry"));
                if settled.contains("gated.txt") {
                    return settled;
                }
            }
            panic!("diff stream closed before the rebase settled");
        })
        .await
        .expect("settle poller must publish a diff without another file event");
        assert!(
            settled.contains("gated.txt"),
            "settle poller must deliver the post-rebase diff, got {settled:?}"
        );
    }

    /// A pass publishes its completion only after every message is queued.
    async fn collect_messages(handle: &mut DiffStreamHandle) -> Vec<LogEntry> {
        use futures::FutureExt as _;
        tokio::time::timeout(Duration::from_secs(5), handle.completed_passes.recv())
            .await
            .expect("diff pass must finish")
            .expect("diff pass observer must remain open");
        let mut out = Vec::new();
        while let Some(Some(entry)) = handle.next().now_or_never() {
            out.push(entry.expect("diff pass must not fail"));
        }
        out
    }

    /// The snapshot contract: a worktree with no changes still produces a first
    /// message. Without it a client waiting for the initial snapshot cannot
    /// distinguish "no changes" from a stalled socket, and reconnects forever.
    #[tokio::test]
    async fn empty_initial_diff_still_sends_snapshot_complete() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        init_project(&dir);

        let (_feed, events) = live_feed();
        let mut handle = create(
            GitService::new(),
            dir.clone(),
            BaseSource::MergeBase {
                repo_path: dir.clone(),
                branch: "feature".to_string(),
                target: "main".to_string(),
            },
            false,
            events,
        );

        let first = tokio::time::timeout(Duration::from_secs(5), handle.next())
            .await
            .expect("a first message must arrive even for an empty diff")
            .expect("stream must stay open")
            .unwrap();
        assert!(is_snapshot_complete(&first), "got {first:?}");
        assert!(collect_diff_set(&mut handle).await.is_empty());
    }

    /// With changes present, the snapshot-complete marker follows the initial
    /// entries, so a consumer can treat everything before it as the full
    /// initial set.
    #[tokio::test]
    async fn snapshot_complete_follows_initial_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        init_project(&dir);
        write(&dir, "feature.txt", "feature work\n");
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", "feature work"]);

        let (_feed, events) = live_feed();
        let mut handle = create(
            GitService::new(),
            dir.clone(),
            BaseSource::MergeBase {
                repo_path: dir.clone(),
                branch: "feature".to_string(),
                target: "main".to_string(),
            },
            false,
            events,
        );

        let messages = collect_messages(&mut handle).await;
        let marker_index = messages
            .iter()
            .position(is_snapshot_complete)
            .expect("snapshot-complete marker must be sent");
        let keys_before_marker = diff_keys(&messages[..marker_index]);
        assert_eq!(
            keys_before_marker,
            vec![("add".to_string(), "feature.txt".to_string())]
        );
        assert_eq!(
            marker_index,
            messages.len() - 1,
            "marker closes the snapshot"
        );
    }

    /// Read the stream up to the snapshot-complete marker and return the
    /// paths it added.
    async fn snapshot_paths(handle: &mut DiffStreamHandle) -> HashSet<String> {
        let mut paths = HashSet::new();
        loop {
            let entry = tokio::time::timeout(Duration::from_secs(20), handle.next())
                .await
                .expect("the snapshot must keep flowing")
                .expect("the stream must stay open")
                .expect("snapshot entries are not errors");
            if is_snapshot_complete(&entry) {
                return paths;
            }
            apply_diff_entry(&mut paths, entry);
        }
    }

    /// The stream is handed out before the snapshot is produced, so a
    /// snapshot larger than the channel flows at the consumer's pace instead
    /// of filling the channel with nobody reading it.
    #[tokio::test]
    async fn a_snapshot_larger_than_the_channel_reaches_the_consumer() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        init_project(&dir);
        let count = DIFF_STREAM_CHANNEL_CAPACITY + 100;
        for n in 0..count {
            write(&dir, &format!("file-{n}.txt"), "content\n");
        }

        let (_feed, events) = live_feed();
        let mut handle = tokio::time::timeout(Duration::from_secs(5), async {
            create(
                GitService::new(),
                dir.clone(),
                BaseSource::MergeBase {
                    repo_path: dir.clone(),
                    branch: "feature".to_string(),
                    target: "main".to_string(),
                },
                true,
                events,
            )
        })
        .await
        .expect("opening a stream must not wait for its snapshot");

        assert_eq!(snapshot_paths(&mut handle).await.len(), count);
    }

    /// The snapshot is read only once the watcher is live, so a change made
    /// while the watcher is still starting is part of it rather than lost
    /// between the snapshot and the first event.
    #[tokio::test]
    async fn the_snapshot_waits_for_the_watcher_to_be_live() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        init_project(&dir);

        let feed = WorktreeFeed::new();
        let mut handle = create(
            GitService::new(),
            dir.clone(),
            BaseSource::MergeBase {
                repo_path: dir.clone(),
                branch: "feature".to_string(),
                target: "main".to_string(),
            },
            false,
            feed.subscribe(),
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(300), handle.next())
                .await
                .is_err(),
            "no snapshot may be read before the watcher is live"
        );

        write(
            &dir,
            "during-startup.txt",
            "written before the watcher was live\n",
        );
        feed.set_readiness(Readiness::Live);
        let snapshot = snapshot_paths(&mut handle).await;
        assert!(snapshot.contains("during-startup.txt"), "got {snapshot:?}");
    }

    /// A batch queued while the snapshot was read is replayed afterwards.
    #[tokio::test]
    async fn changes_queued_during_the_snapshot_are_replayed() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        init_project(&dir);

        let (feed, events) = live_feed();
        let mut handle = create(
            GitService::new(),
            dir.clone(),
            BaseSource::MergeBase {
                repo_path: dir.clone(),
                branch: "feature".to_string(),
                target: "main".to_string(),
            },
            false,
            events,
        );
        // Queued before the producer has necessarily read anything.
        write(&dir, "late.txt", "late\n");
        let batch: WorktreeEventBatch = StdArc::new(vec![filesystem::WorktreeEvent {
            kind: filesystem::WorktreeEventKind::Created,
            relative_path: "late.txt".to_string(),
            is_dir: false,
        }]);
        feed.publish(batch);

        let mut paths = snapshot_paths(&mut handle).await;
        while !paths.contains("late.txt") {
            let entry = tokio::time::timeout(Duration::from_secs(5), handle.next())
                .await
                .expect("the queued change must be replayed")
                .expect("the stream must stay open")
                .expect("replayed entries are not errors");
            apply_diff_entry(&mut paths, entry);
        }
    }
}
