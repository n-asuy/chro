//! Shared watcher for git metadata (`.git`) state changes.
//!
//! The worktree watcher deliberately drops everything under `.git`, so commits,
//! checkouts, staging, and rebases are invisible to it. This module is the
//! second signal source: one recursive watcher per canonical *common dir*
//! (`.git` of the main repository), shared by every worktree linked to it.
//!
//! A single recursive watch is used on purpose: linked-worktree git dirs live
//! *inside* the common dir (`.git/worktrees/<name>/`), so one watch covers the
//! refs shared by all worktrees plus every per-worktree HEAD/index. High-churn
//! subtrees (`objects/`, `logs/`) and git's transient `*.lock` files are
//! dropped by a whitelist classifier inside the watcher callback, before
//! anything reaches the debounce buffer. This also keeps behaviour correct on
//! backends that do not honour non-recursive watches.
//!
//! Events are scope-tagged: ref changes are `Shared` (a branch tip moving is
//! relevant to every worktree's branch list and ahead/behind), while
//! HEAD/index/operation changes are tagged with the owning git dir so
//! subscribers can drop other worktrees' local churn via
//! [`GitStateEvent::applies_to`].
//!
//! A shared ref change is a [`GitStateEventKind::RefsChanged`] carrying the
//! ref name. Each subscription additionally reports it as
//! [`GitStateEventKind::HeadMoved`] only when the ref can change *its*
//! worktree's HEAD commit: the ref is the branch its HEAD points to, or the
//! change is a `packed-refs` rewrite that may hold that branch. Many agents
//! committing on their own branches in linked worktrees therefore do not look
//! like HEAD moves to the main checkout or to each other.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

#[cfg(target_os = "macos")]
use ignore::WalkBuilder;
#[cfg(not(target_os = "macos"))]
use notify::{
    Config as NotifyConfig, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
};
use tokio::{
    sync::{broadcast, mpsc, watch},
    task::JoinHandle,
    time::MissedTickBehavior,
};

use crate::watcher::{FilesystemWatcherError, Readiness, WatcherUnavailable};

/// Window over which raw events are coalesced before broadcasting a batch.
const DEBOUNCE_WINDOW: Duration = Duration::from_millis(200);
/// How often an idle watcher checks whether it still has subscribers.
const IDLE_POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Broadcast backlog. Each item is a coalesced batch of at most a handful of
/// distinct (kind, scope) pairs, so this is generous.
const EVENT_CHANNEL_CAPACITY: usize = 64;
const INGEST_CHANNEL_CAPACITY: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GitStateEventKind {
    /// This worktree's HEAD commit may have changed: its HEAD file was
    /// rewritten (checkout, detach, rebase) or the branch it points to moved
    /// (commit, reset, fast-forward).
    HeadMoved,
    /// A ref changed: a branch was created, deleted or moved, a
    /// remote-tracking ref or tag was updated, or `packed-refs` was
    /// rewritten. Relevant to branch lists and to comparisons against a
    /// specific ref (merge-base with a target branch, ahead/behind upstream).
    RefsChanged,
    /// The index changed: staging, unstaging, or a checkout updating it.
    IndexChanged,
    /// An in-progress operation started or finished (`rebase-merge/`,
    /// `rebase-apply/`, `MERGE_HEAD` appeared or disappeared).
    OperationChanged,
}

/// Which worktrees a git state change is relevant to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum GitEventScope {
    /// Shared repository state (refs): relevant to every linked worktree.
    Shared,
    /// State private to one worktree's git dir (HEAD, index, operations).
    Worktree(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GitStateEvent {
    pub kind: GitStateEventKind,
    pub scope: GitEventScope,
    /// For [`GitStateEventKind::RefsChanged`]: the full name of the loose ref
    /// that changed (`refs/heads/main`). `None` when the change cannot be
    /// attributed to one ref (a `packed-refs` rewrite, a dropped-event
    /// overflow) and for every other kind; consumers matching a specific ref
    /// must then assume it may have changed.
    pub ref_name: Option<String>,
}

impl GitStateEvent {
    /// Whether this event is relevant to a subscriber rooted at `git_dir`.
    pub fn applies_to(&self, git_dir: &Path) -> bool {
        match &self.scope {
            GitEventScope::Shared => true,
            GitEventScope::Worktree(owner) => owner == git_dir,
        }
    }
}

/// A batch of coalesced events emitted on one debounce tick.
pub type GitStateEventBatch = Arc<Vec<GitStateEvent>>;

/// A live subscription for one worktree: the shared receiver plus the git
/// dirs used to filter scope-tagged events (see [`GitStateEvent::applies_to`])
/// and to decide which ref changes move this worktree's HEAD.
pub struct GitStateSubscription {
    pub git_dir: PathBuf,
    pub common_dir: PathBuf,
    pub receiver: broadcast::Receiver<GitStateEventBatch>,
    /// Readiness of the registered watcher; useful for injected event sources.
    pub readiness: watch::Receiver<Readiness>,
}

impl GitStateSubscription {
    /// Await registration and the initial snapshot before reading git state.
    /// All later changes are queued, including changes during snapshot reads.
    pub async fn ready(&mut self) -> Result<(), WatcherUnavailable> {
        match self
            .readiness
            .wait_for(|state| *state != Readiness::Starting)
            .await
            .map(|state| *state)
        {
            Ok(Readiness::Live) => Ok(()),
            _ => Err(WatcherUnavailable),
        }
    }

    /// The kinds in `batch` that are relevant to this subscription's worktree.
    ///
    /// A shared ref change is always reported as `RefsChanged`, and also as
    /// `HeadMoved` when it can change this worktree's HEAD commit. That check
    /// reads this worktree's HEAD file (a few bytes), and only for batches
    /// that carry a ref change.
    pub fn relevant_kinds(&self, batch: &GitStateEventBatch) -> HashSet<GitStateEventKind> {
        let mut kinds = HashSet::new();
        let mut head: Option<HeadTarget> = None;
        for event in batch.iter().filter(|event| event.applies_to(&self.git_dir)) {
            kinds.insert(event.kind);
            if event.kind == GitStateEventKind::RefsChanged
                && !kinds.contains(&GitStateEventKind::HeadMoved)
            {
                let head = head.get_or_insert_with(|| HeadTarget::read(&self.git_dir));
                if self.ref_change_moves_head(head, event.ref_name.as_deref()) {
                    kinds.insert(GitStateEventKind::HeadMoved);
                }
            }
        }
        kinds
    }

    /// The refs named by `batch`'s relevant ref changes, or `None` when at
    /// least one could not be attributed to a single ref (consumers must then
    /// treat every ref as possibly changed). Empty when no ref changed.
    pub fn changed_refs(&self, batch: &GitStateEventBatch) -> Option<BTreeSet<String>> {
        batch
            .iter()
            .filter(|event| {
                event.kind == GitStateEventKind::RefsChanged && event.applies_to(&self.git_dir)
            })
            .map(|event| event.ref_name.clone())
            .collect()
    }

    /// Whether a change to `ref_name` (`None`: `packed-refs` or unknown) can
    /// change the commit `head` resolves to.
    fn ref_change_moves_head(&self, head: &HeadTarget, ref_name: Option<&str>) -> bool {
        match (head, ref_name) {
            // HEAD holds a commit id; only its own file can move it.
            (HeadTarget::Detached, _) => false,
            // Cannot tell where HEAD points: stay conservative.
            (HeadTarget::Unknown, _) => true,
            // Directory-level events (a ref namespace appearing or vanishing)
            // name a prefix of the branch.
            (HeadTarget::Branch(branch), Some(name)) => {
                branch == name
                    || branch
                        .strip_prefix(name)
                        .is_some_and(|rest| rest.starts_with('/'))
            }
            // A loose ref takes precedence over its `packed-refs` entry, so a
            // rewrite can only move a branch that has no loose file.
            (HeadTarget::Branch(branch), None) => !self.common_dir.join(branch).is_file(),
        }
    }
}

/// Where a worktree's HEAD file points.
#[derive(Debug, Clone, PartialEq, Eq)]
enum HeadTarget {
    /// A symbolic ref to this full ref name (`refs/heads/main`).
    Branch(String),
    /// A commit id: detached HEAD.
    Detached,
    /// The HEAD file could not be read.
    Unknown,
}

impl HeadTarget {
    fn read(git_dir: &Path) -> Self {
        match fs::read_to_string(git_dir.join("HEAD")) {
            Ok(content) => match content.trim().strip_prefix("ref:") {
                Some(target) => HeadTarget::Branch(target.trim().to_string()),
                None => HeadTarget::Detached,
            },
            Err(_) => HeadTarget::Unknown,
        }
    }
}

/// The two directories that define a worktree's git state location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedGitDirs {
    /// This worktree's own git dir: `.git` itself for the main worktree, or
    /// `<common>/worktrees/<name>` for a linked worktree (via the gitfile).
    pub git_dir: PathBuf,
    /// The repository-wide git dir holding shared state (refs, packed-refs).
    pub common_dir: PathBuf,
}

/// Resolve `worktree`'s git dir and common dir, following the gitfile
/// (`.git` as a file containing `gitdir: <path>`) and the `commondir` file
/// linked worktrees carry. Returns `None` when `worktree` is not a git
/// worktree at all.
pub fn resolve_git_dirs(worktree: &Path) -> Option<ResolvedGitDirs> {
    let dot_git = worktree.join(".git");
    let metadata = fs::metadata(&dot_git).ok()?;

    let git_dir = if metadata.is_dir() {
        dot_git
    } else {
        let content = fs::read_to_string(&dot_git).ok()?;
        let target = content.strip_prefix("gitdir:")?.trim();
        let target = Path::new(target);
        if target.is_absolute() {
            target.to_path_buf()
        } else {
            worktree.join(target)
        }
    };
    let git_dir = canonicalize_lossy(&git_dir);
    if !git_dir.is_dir() {
        return None;
    }

    let common_dir = match fs::read_to_string(git_dir.join("commondir")) {
        Ok(content) => {
            let target = Path::new(content.trim());
            let absolute = if target.is_absolute() {
                target.to_path_buf()
            } else {
                git_dir.join(target)
            };
            canonicalize_lossy(&absolute)
        }
        Err(_) => git_dir.clone(),
    };

    Some(ResolvedGitDirs {
        git_dir,
        common_dir,
    })
}

struct WatcherEntry {
    readiness: watch::Sender<Readiness>,
    sender: broadcast::Sender<GitStateEventBatch>,
    task: JoinHandle<()>,
    id: u64,
}

/// Owns one recursive watcher per canonical common dir and hands out
/// scope-filtering subscriptions per worktree. Cloning shares the registry.
#[derive(Clone, Default)]
pub struct GitStateWatcherService {
    watchers: Arc<Mutex<HashMap<PathBuf, WatcherEntry>>>,
    next_id: Arc<AtomicU64>,
}

impl GitStateWatcherService {
    /// Subscribe to git state events for `worktree_path`. Worktrees sharing a
    /// common dir share one watcher. Returns `None` when the path is not a git
    /// worktree. Await `ready()` before reading the initial git snapshot.
    pub fn subscribe(&self, worktree_path: &Path) -> Option<GitStateSubscription> {
        let dirs = resolve_git_dirs(worktree_path)?;
        let common_dir = dirs.common_dir.clone();

        let mut watchers = self.watchers.lock().unwrap();

        // Drop a dead entry (its task exited) before reusing the slot.
        if watchers
            .get(&common_dir)
            .is_some_and(|entry| entry.task.is_finished())
        {
            watchers.remove(&common_dir);
        }

        let (receiver, readiness) = if let Some(entry) = watchers.get(&common_dir) {
            (entry.sender.subscribe(), entry.readiness.subscribe())
        } else {
            let (sender, receiver) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
            let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
            let (readiness, ready) = watch::channel(Readiness::Starting);
            let task =
                self.spawn_watcher(common_dir.clone(), id, sender.clone(), readiness.clone());
            watchers.insert(
                common_dir,
                WatcherEntry {
                    sender,
                    task,
                    id,
                    readiness,
                },
            );
            (receiver, ready)
        };

        Some(GitStateSubscription {
            git_dir: dirs.git_dir,
            common_dir: dirs.common_dir,
            receiver,
            readiness,
        })
    }

    fn remove_if_matching(&self, common_dir: &Path, id: u64) {
        let mut watchers = self.watchers.lock().unwrap();
        if watchers.get(common_dir).is_some_and(|entry| entry.id == id) {
            watchers.remove(common_dir);
        }
    }

    fn spawn_watcher(
        &self,
        common_dir: PathBuf,
        id: u64,
        sender: broadcast::Sender<GitStateEventBatch>,
        readiness: watch::Sender<Readiness>,
    ) -> JoinHandle<()> {
        let this = self.clone();

        tokio::spawn(async move {
            let (ingest_tx, mut ingest_rx) =
                mpsc::channel::<GitStateEvent>(INGEST_CHANNEL_CAPACITY);
            let overflowed = Arc::new(AtomicBool::new(false));

            let build_dir = common_dir.clone();
            let callback_overflowed = overflowed.clone();
            let watcher = match tokio::task::spawn_blocking(move || {
                build_watcher(&build_dir, ingest_tx, callback_overflowed)
            })
            .await
            {
                Ok(Ok(watcher)) => watcher,
                Ok(Err(err)) => {
                    tracing::error!(
                        common_dir = %common_dir.display(),
                        "failed to build git state watcher: {err}"
                    );
                    readiness.send_replace(Readiness::Failed);
                    this.remove_if_matching(&common_dir, id);
                    return;
                }
                Err(join_err) => {
                    tracing::error!("git state watcher build join error: {join_err}");
                    readiness.send_replace(Readiness::Failed);
                    this.remove_if_matching(&common_dir, id);
                    return;
                }
            };
            // Keep the watcher alive for as long as this task runs.
            let _watcher = watcher;
            readiness.send_replace(Readiness::Live);

            let mut pending: HashSet<GitStateEvent> = HashSet::new();
            let mut flush = tokio::time::interval(DEBOUNCE_WINDOW);
            flush.set_missed_tick_behavior(MissedTickBehavior::Skip);
            let mut idle = tokio::time::interval(IDLE_POLL_INTERVAL);
            idle.set_missed_tick_behavior(MissedTickBehavior::Skip);

            loop {
                tokio::select! {
                    received = ingest_rx.recv() => {
                        match received {
                            Some(event) => {
                                pending.insert(event);
                            }
                            None => break,
                        }
                    }
                    _ = flush.tick() => {
                        let did_overflow = overflowed.swap(false, Ordering::AcqRel);
                        if pending.is_empty() && !did_overflow {
                            continue;
                        }
                        if did_overflow {
                            // Events were dropped: anything may have changed.
                            pending.extend(
                                [
                                    GitStateEventKind::HeadMoved,
                                    GitStateEventKind::RefsChanged,
                                    GitStateEventKind::IndexChanged,
                                    GitStateEventKind::OperationChanged,
                                ]
                                .map(|kind| GitStateEvent {
                                    kind,
                                    scope: GitEventScope::Shared,
                                    ref_name: None,
                                }),
                            );
                        }
                        let batch: Vec<GitStateEvent> = pending.drain().collect();
                        let _ = sender.send(Arc::new(batch));
                    }
                    _ = idle.tick() => {
                        if pending.is_empty()
                            && !overflowed.load(Ordering::Acquire)
                            && sender.receiver_count() == 0
                        {
                            break;
                        }
                    }
                }
            }

            readiness.send_replace(Readiness::Failed);
            this.remove_if_matching(&common_dir, id);
        })
    }

    #[cfg(test)]
    fn watcher_count(&self) -> usize {
        self.watchers.lock().unwrap().len()
    }
}

/// Build a recursive watcher over the common dir whose callback classifies
/// events through the whitelist before they reach the debounce buffer.
#[cfg(not(target_os = "macos"))]
fn build_watcher(
    common_dir: &Path,
    ingest_tx: mpsc::Sender<GitStateEvent>,
    overflowed: Arc<AtomicBool>,
) -> Result<RecommendedWatcher, FilesystemWatcherError> {
    let root = common_dir.to_path_buf();

    let mut watcher = RecommendedWatcher::new(
        move |result: Result<Event, notify::Error>| {
            let Ok(event) = result else {
                return;
            };
            if !matches!(
                event.kind,
                EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
            ) {
                return;
            }
            for absolute_path in event.paths {
                let Ok(relative) = absolute_path.strip_prefix(&root) else {
                    continue;
                };
                let Some(event) = classify(&root, relative) else {
                    continue;
                };
                // Channel only closes once this watcher is dropped; ignore errors.
                if matches!(
                    ingest_tx.try_send(event),
                    Err(mpsc::error::TrySendError::Full(_))
                ) {
                    overflowed.store(true, Ordering::Release);
                }
            }
        },
        NotifyConfig::default(),
    )?;

    watcher.watch(common_dir, RecursiveMode::Recursive)?;
    Ok(watcher)
}

#[cfg(target_os = "macos")]
fn build_watcher(
    common_dir: &Path,
    ingest_tx: mpsc::Sender<GitStateEvent>,
    overflowed: Arc<AtomicBool>,
) -> Result<crate::mac_snapshot::FilteredSnapshotWatcher, FilesystemWatcherError> {
    use crate::mac_snapshot::FilteredSnapshotWatcher;

    let root = common_dir.to_path_buf();
    let hint_root = root.clone();
    Ok(FilteredSnapshotWatcher::new(
        common_dir,
        move |path| git_snapshot_path_matters(&hint_root, path),
        GitStateSource { root: root.clone() },
        move |_kind, path, _fingerprint| {
            let Ok(relative) = path.strip_prefix(&root) else {
                return;
            };
            let Some(event) = classify(&root, relative) else {
                return;
            };
            if matches!(
                ingest_tx.try_send(event),
                Err(mpsc::error::TrySendError::Full(_))
            ) {
                overflowed.store(true, Ordering::Release);
            }
        },
    )?)
}

/// The state-bearing files of one common dir.
#[cfg(target_os = "macos")]
struct GitStateSource {
    root: PathBuf,
}

#[cfg(target_os = "macos")]
impl crate::mac_snapshot::SnapshotSource for GitStateSource {
    fn scan(&mut self, scope: &Path) -> std::io::Result<crate::mac_snapshot::Snapshot> {
        use crate::mac_snapshot::{Fingerprint, Snapshot};

        let mut snapshot = Snapshot::new();
        if !git_snapshot_path_matters(&self.root, scope) {
            return Ok(snapshot);
        }
        let mut builder = WalkBuilder::new(scope);
        let filter_root = self.root.clone();
        builder
            .standard_filters(false)
            .hidden(false)
            .follow_links(false)
            .filter_entry(move |entry| git_snapshot_path_matters(&filter_root, entry.path()));

        for result in builder.build() {
            let entry = match result {
                Ok(entry) => entry,
                Err(error) => {
                    let error = error
                        .into_io_error()
                        .unwrap_or_else(|| std::io::Error::other("git-state scan failed"));
                    // The scope or an entry vanished while it was read.
                    if error.kind() == std::io::ErrorKind::NotFound {
                        continue;
                    }
                    return Err(error);
                }
            };
            let path = entry.path();
            let Ok(relative) = path.strip_prefix(&self.root) else {
                continue;
            };
            if relative.as_os_str().is_empty() || classify(&self.root, relative).is_none() {
                continue;
            }
            // A ref is a file. A directory under refs/ changes whenever a ref
            // inside it is written, and as an event it would name a prefix of
            // every branch below it, reading as a move of the checked-out one.
            if relative.starts_with("refs") && entry.file_type().is_some_and(|kind| kind.is_dir()) {
                continue;
            }
            if let Ok(metadata) = entry.metadata() {
                snapshot.insert(path.to_path_buf(), Fingerprint::from_metadata(&metadata));
            }
        }
        Ok(snapshot)
    }
}

/// Only state-bearing paths and their ancestors can affect a git snapshot.
/// In particular, never walk LFS payloads, submodule object stores, hooks or
/// linked-worktree reflogs just to find HEAD/index/refs.
#[cfg(target_os = "macos")]
fn git_snapshot_path_matters(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    relative.as_os_str().is_empty()
        || relative == Path::new("worktrees")
        || relative.parent() == Some(Path::new("worktrees"))
        || classify(root, relative).is_some()
}

/// Classify a path relative to the common dir into a scoped event, or `None`
/// for irrelevant churn. Whitelist-based: only known git state files produce
/// events; everything else (`objects/`, `logs/`, `*.lock`, temp files) is
/// dropped here, on the watcher callback thread.
fn classify(common_dir: &Path, relative: &Path) -> Option<GitStateEvent> {
    let mut components = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => name.to_str(),
            _ => None,
        });
    let first = components.next()?;

    // git writes state files via `<name>.lock` + rename; the lock churn is
    // noise (and, during long operations, a debounce-window flood).
    if relative
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".lock"))
    {
        return None;
    }

    match first {
        // High-churn subtrees, dropped before anything else.
        "objects" | "logs" => None,
        "refs" => Some(GitStateEvent {
            kind: GitStateEventKind::RefsChanged,
            scope: GitEventScope::Shared,
            ref_name: Some(
                std::iter::once(first)
                    .chain(components)
                    .collect::<Vec<_>>()
                    .join("/"),
            ),
        }),
        "packed-refs" => Some(GitStateEvent {
            kind: GitStateEventKind::RefsChanged,
            scope: GitEventScope::Shared,
            ref_name: None,
        }),
        "worktrees" => {
            let name = components.next()?;
            let rest = components.next()?;
            let git_dir = common_dir.join("worktrees").join(name);
            classify_local(rest).map(|kind| GitStateEvent {
                kind,
                scope: GitEventScope::Worktree(git_dir),
                ref_name: None,
            })
        }
        other => classify_local(other).map(|kind| GitStateEvent {
            kind,
            scope: GitEventScope::Worktree(common_dir.to_path_buf()),
            ref_name: None,
        }),
    }
}

/// Classify a file directly inside one git dir (the main one or a linked
/// worktree's) into a worktree-scoped event kind.
fn classify_local(name: &str) -> Option<GitStateEventKind> {
    match name {
        "HEAD" => Some(GitStateEventKind::HeadMoved),
        "index" => Some(GitStateEventKind::IndexChanged),
        "MERGE_HEAD" | "rebase-merge" | "rebase-apply" => Some(GitStateEventKind::OperationChanged),
        _ => None,
    }
}

fn canonicalize_lossy(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use tokio::time::{sleep, timeout, Duration, Instant};

    fn git(dir: &Path, args: &[&str]) {
        let output = process::std_command("git")
            .arg("-c")
            .arg("user.email=test@example.com")
            .arg("-c")
            .arg("user.name=test")
            .arg("-c")
            .arg("commit.gpgsign=false")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("failed to run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn init_repo(dir: &Path) {
        git(dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("file.txt"), "one").unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "-q", "-m", "initial"]);
    }

    async fn wait_for_watcher_count(service: &GitStateWatcherService, expected: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if service.watcher_count() == expected {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for watcher count {expected}, actual {}",
                service.watcher_count()
            );
            sleep(Duration::from_millis(50)).await;
        }
    }

    /// Receive batches until one contains an event of `kind` relevant to the
    /// subscription, or time out.
    async fn expect_kind(subscription: &mut GitStateSubscription, kind: GitStateEventKind) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let batch = timeout(remaining, subscription.receiver.recv())
                .await
                .unwrap_or_else(|_| panic!("timed out waiting for {kind:?}"))
                .expect("git state receiver should stay open");
            if subscription.relevant_kinds(&batch).contains(&kind) {
                return;
            }
        }
    }

    /// Receive batches until one carries `kind`, then keep draining for a
    /// settle window; no batch in that time may carry `forbidden`.
    async fn expect_kind_without(
        subscription: &mut GitStateSubscription,
        kind: GitStateEventKind,
        forbidden: GitStateEventKind,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut seen = false;
        let mut settle_until = deadline;
        loop {
            let remaining = settle_until.saturating_duration_since(Instant::now());
            let Ok(batch) = timeout(remaining, subscription.receiver.recv()).await else {
                break;
            };
            let kinds = subscription.relevant_kinds(&batch.expect("receiver stays open"));
            assert!(
                !kinds.contains(&forbidden),
                "unexpected {forbidden:?} in {kinds:?}"
            );
            if kinds.contains(&kind) && !seen {
                seen = true;
                settle_until = Instant::now() + Duration::from_millis(600);
            }
        }
        assert!(seen, "timed out waiting for {kind:?}");
    }

    #[test]
    fn classify_maps_state_files_and_drops_noise() {
        let common = Path::new("/repo/.git");
        let event = |path: &str| classify(common, Path::new(path));

        assert_eq!(
            event("refs/heads/main"),
            Some(GitStateEvent {
                kind: GitStateEventKind::RefsChanged,
                scope: GitEventScope::Shared,
                ref_name: Some("refs/heads/main".to_string()),
            })
        );
        assert_eq!(
            event("refs/heads/ch/a1b2").and_then(|e| e.ref_name),
            Some("refs/heads/ch/a1b2".to_string())
        );
        assert_eq!(
            event("packed-refs"),
            Some(GitStateEvent {
                kind: GitStateEventKind::RefsChanged,
                scope: GitEventScope::Shared,
                ref_name: None,
            })
        );
        assert_eq!(
            event("HEAD").map(|e| (e.kind, e.scope)),
            Some((
                GitStateEventKind::HeadMoved,
                GitEventScope::Worktree(common.to_path_buf())
            ))
        );
        assert_eq!(
            event("index").map(|e| e.kind),
            Some(GitStateEventKind::IndexChanged)
        );
        assert_eq!(
            event("worktrees/wt1/index").map(|e| (e.kind, e.scope)),
            Some((
                GitStateEventKind::IndexChanged,
                GitEventScope::Worktree(common.join("worktrees/wt1"))
            ))
        );
        assert_eq!(
            event("worktrees/wt1/rebase-merge/msgnum").map(|e| e.kind),
            Some(GitStateEventKind::OperationChanged)
        );

        assert_eq!(event("index.lock"), None);
        assert_eq!(event("refs/heads/main.lock"), None);
        assert_eq!(event("objects/ab/cdef0123"), None);
        assert_eq!(event("logs/HEAD"), None);
        assert_eq!(event("config"), None);
        assert_eq!(event("FETCH_HEAD"), None);
        assert_eq!(event("worktrees/wt1"), None);
    }

    fn ref_event(ref_name: Option<&str>) -> GitStateEvent {
        GitStateEvent {
            kind: GitStateEventKind::RefsChanged,
            scope: GitEventScope::Shared,
            ref_name: ref_name.map(str::to_string),
        }
    }

    /// A fake common dir with a main git dir on `main` and a linked
    /// worktree's git dir on `wt1`; HEAD files only, no real repository.
    fn fake_git_dirs(root: &Path) -> (PathBuf, PathBuf) {
        let common = root.join(".git");
        let linked = common.join("worktrees/wt1");
        std::fs::create_dir_all(&linked).unwrap();
        std::fs::write(common.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(linked.join("HEAD"), "ref: refs/heads/wt1\n").unwrap();
        (common, linked)
    }

    fn detached_subscription(git_dir: &Path, common_dir: &Path) -> GitStateSubscription {
        let (_sender, receiver) = broadcast::channel(1);
        GitStateSubscription {
            git_dir: git_dir.to_path_buf(),
            common_dir: common_dir.to_path_buf(),
            receiver,
            readiness: watch::channel(Readiness::Live).1,
        }
    }

    #[test]
    fn a_ref_change_moves_head_only_for_the_worktree_on_that_branch() {
        let dir = tempdir().unwrap();
        let (common, linked) = fake_git_dirs(dir.path());
        let main_sub = detached_subscription(&common, &common);
        let linked_sub = detached_subscription(&linked, &common);
        let batch: GitStateEventBatch = Arc::new(vec![ref_event(Some("refs/heads/wt1"))]);

        assert_eq!(
            main_sub.relevant_kinds(&batch),
            HashSet::from([GitStateEventKind::RefsChanged]),
            "another worktree's branch moving is a ref change, not a HEAD move"
        );
        assert_eq!(
            linked_sub.relevant_kinds(&batch),
            HashSet::from([GitStateEventKind::RefsChanged, GitStateEventKind::HeadMoved]),
        );

        let main_moved: GitStateEventBatch = Arc::new(vec![ref_event(Some("refs/heads/main"))]);
        assert!(main_sub
            .relevant_kinds(&main_moved)
            .contains(&GitStateEventKind::HeadMoved));
        assert!(!linked_sub
            .relevant_kinds(&main_moved)
            .contains(&GitStateEventKind::HeadMoved));
    }

    #[test]
    fn a_detached_head_ignores_every_ref_change() {
        let dir = tempdir().unwrap();
        let (common, linked) = fake_git_dirs(dir.path());
        std::fs::write(
            linked.join("HEAD"),
            "0123456789abcdef0123456789abcdef01234567\n",
        )
        .unwrap();
        let linked_sub = detached_subscription(&linked, &common);
        let batch: GitStateEventBatch = Arc::new(vec![
            ref_event(Some("refs/heads/wt1")),
            ref_event(Some("refs/heads/main")),
            ref_event(None),
        ]);

        assert_eq!(
            linked_sub.relevant_kinds(&batch),
            HashSet::from([GitStateEventKind::RefsChanged])
        );
    }

    #[test]
    fn a_packed_refs_rewrite_moves_head_unless_a_loose_ref_shadows_the_branch() {
        let dir = tempdir().unwrap();
        let (common, _linked) = fake_git_dirs(dir.path());
        let main_sub = detached_subscription(&common, &common);
        let batch: GitStateEventBatch = Arc::new(vec![ref_event(None)]);

        assert!(
            main_sub
                .relevant_kinds(&batch)
                .contains(&GitStateEventKind::HeadMoved),
            "a packed branch may have moved"
        );

        std::fs::create_dir_all(common.join("refs/heads")).unwrap();
        std::fs::write(
            common.join("refs/heads/main"),
            "0123456789abcdef0123456789abcdef01234567\n",
        )
        .unwrap();
        assert_eq!(
            main_sub.relevant_kinds(&batch),
            HashSet::from([GitStateEventKind::RefsChanged]),
            "a loose ref wins over packed-refs, so the rewrite cannot move HEAD"
        );
    }

    #[test]
    fn an_unreadable_head_treats_every_ref_change_as_a_head_move() {
        let dir = tempdir().unwrap();
        let missing = dir.path().join("gone/.git");
        let sub = detached_subscription(&missing, &missing);
        let batch: GitStateEventBatch = Arc::new(vec![ref_event(Some("refs/heads/other"))]);

        assert!(sub
            .relevant_kinds(&batch)
            .contains(&GitStateEventKind::HeadMoved));
    }

    #[test]
    fn changed_refs_names_each_ref_or_none_when_unattributable() {
        let dir = tempdir().unwrap();
        let (common, _linked) = fake_git_dirs(dir.path());
        let sub = detached_subscription(&common, &common);

        let named: GitStateEventBatch = Arc::new(vec![
            ref_event(Some("refs/heads/wt1")),
            ref_event(Some("refs/remotes/origin/main")),
            GitStateEvent {
                kind: GitStateEventKind::IndexChanged,
                scope: GitEventScope::Worktree(common.clone()),
                ref_name: None,
            },
        ]);
        assert_eq!(
            sub.changed_refs(&named),
            Some(BTreeSet::from([
                "refs/heads/wt1".to_string(),
                "refs/remotes/origin/main".to_string(),
            ]))
        );

        let packed: GitStateEventBatch =
            Arc::new(vec![ref_event(Some("refs/heads/wt1")), ref_event(None)]);
        assert_eq!(sub.changed_refs(&packed), None);
    }

    #[test]
    fn resolves_main_and_linked_worktree_dirs() {
        let dir = tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        let main = resolve_git_dirs(&repo).expect("main worktree should resolve");
        assert_eq!(main.git_dir, repo.join(".git"));
        assert_eq!(main.common_dir, repo.join(".git"));

        let linked = root.join("wt1");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                linked.to_str().unwrap(),
                "-b",
                "wt1",
            ],
        );
        let resolved = resolve_git_dirs(&linked).expect("linked worktree should resolve");
        assert_eq!(resolved.git_dir, repo.join(".git/worktrees/wt1"));
        assert_eq!(resolved.common_dir, repo.join(".git"));

        assert!(
            resolve_git_dirs(&root).is_none(),
            "non-repo dir resolves to None"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn commit_and_stage_emit_scoped_events() {
        let dir = tempdir().unwrap();
        let repo = dunce::canonicalize(dir.path()).unwrap().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        let service = GitStateWatcherService::default();
        let mut subscription = service.subscribe(&repo).expect("repo should subscribe");
        timeout(Duration::from_secs(5), subscription.ready())
            .await
            .unwrap()
            .unwrap();
        let mut joined = service.subscribe(&repo).unwrap();
        timeout(Duration::from_secs(1), joined.ready())
            .await
            .unwrap()
            .unwrap();

        std::fs::write(repo.join("file.txt"), "two").unwrap();
        git(&repo, &["add", "."]);
        expect_kind(&mut subscription, GitStateEventKind::IndexChanged).await;

        git(&repo, &["commit", "-q", "-m", "second"]);
        expect_kind(&mut subscription, GitStateEventKind::HeadMoved).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn operation_dirs_toggle_operation_changed() {
        let dir = tempdir().unwrap();
        let repo = dunce::canonicalize(dir.path()).unwrap().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        let service = GitStateWatcherService::default();
        let mut subscription = service.subscribe(&repo).expect("repo should subscribe");
        wait_for_watcher_count(&service, 1).await;
        subscription.ready().await.unwrap();

        std::fs::create_dir(repo.join(".git/rebase-merge")).unwrap();
        expect_kind(&mut subscription, GitStateEventKind::OperationChanged).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn lock_files_do_not_emit() {
        let dir = tempdir().unwrap();
        let repo = dunce::canonicalize(dir.path()).unwrap().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        let service = GitStateWatcherService::default();
        let mut subscription = service.subscribe(&repo).expect("repo should subscribe");
        wait_for_watcher_count(&service, 1).await;
        subscription.ready().await.unwrap();

        std::fs::write(repo.join(".git/index.lock"), "lock").unwrap();
        std::fs::remove_file(repo.join(".git/index.lock")).unwrap();

        assert!(
            timeout(Duration::from_millis(500), subscription.receiver.recv())
                .await
                .is_err(),
            "lock file churn should not be forwarded"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn linked_worktrees_share_one_watcher_and_scope_local_events() {
        let dir = tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let wt1 = root.join("wt1");
        git(
            &repo,
            &["worktree", "add", "-q", wt1.to_str().unwrap(), "-b", "wt1"],
        );

        let service = GitStateWatcherService::default();
        let mut main_sub = service.subscribe(&repo).expect("main should subscribe");
        let mut linked_sub = service.subscribe(&wt1).expect("linked should subscribe");
        wait_for_watcher_count(&service, 1).await;
        main_sub.ready().await.unwrap();
        linked_sub.ready().await.unwrap();

        // A commit in the linked worktree moves its own branch: HEAD moved
        // there, while the main worktree only sees a ref change.
        std::fs::write(wt1.join("file.txt"), "linked change").unwrap();
        git(&wt1, &["add", "."]);
        git(&wt1, &["commit", "-q", "-m", "linked commit"]);
        expect_kind(&mut linked_sub, GitStateEventKind::HeadMoved).await;
        expect_kind_without(
            &mut main_sub,
            GitStateEventKind::RefsChanged,
            GitStateEventKind::HeadMoved,
        )
        .await;

        // A commit on main moves the main worktree's HEAD, not the linked one's.
        std::fs::write(repo.join("file.txt"), "main change").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "main commit"]);
        expect_kind(&mut main_sub, GitStateEventKind::HeadMoved).await;
        expect_kind_without(
            &mut linked_sub,
            GitStateEventKind::RefsChanged,
            GitStateEventKind::HeadMoved,
        )
        .await;

        // Staging in the linked worktree is local: tagged with its git dir,
        // so the main worktree's filter drops it.
        std::fs::write(wt1.join("file.txt"), "staged only").unwrap();
        git(&wt1, &["add", "."]);
        expect_kind(&mut linked_sub, GitStateEventKind::IndexChanged).await;

        let deadline = Instant::now() + Duration::from_millis(600);
        while let Ok(Ok(batch)) = timeout(
            deadline.saturating_duration_since(Instant::now()),
            main_sub.receiver.recv(),
        )
        .await
        {
            assert!(
                !main_sub
                    .relevant_kinds(&batch)
                    .contains(&GitStateEventKind::IndexChanged),
                "main worktree should not see the linked worktree's index change"
            );
        }
    }
}
