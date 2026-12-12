//! Shared, per-worktree filesystem watcher.
//!
//! A single recursive watcher is created per canonical worktree root and shared
//! by every consumer (the workspace tree, each diff stream, the search and
//! frontmatter indexes). Each consumer holds a [`WorktreeSubscription`]; the
//! watcher lives exactly as long as some subscription does.
//!
//! Subscription contract: [`WorktreeSubscription::ready`] resolves once the
//! native watcher is registered and has its baseline. Every change after that
//! point is delivered on the subscription, so a consumer that reads its
//! snapshot after `ready` and then applies the queued batches can never miss a
//! change. Batches queued during the snapshot are replayed by the consumer
//! (they may repeat what the snapshot already saw, which is harmless).
//!
//! Visibility is decided by the shared [`IgnorePolicy`]. Ignored paths are
//! dropped inside the native callback, before the debounce buffer. A change
//! to the policy itself (a `.gitignore` or `.git/info/exclude` edit) bumps the
//! subscription's [`policy generation`](WorktreeSubscription::policy_generation)
//! before the batch that carries it is published.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

#[cfg(not(target_os = "macos"))]
use notify::{
    Config as NotifyConfig, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
};
use thiserror::Error;
use tokio::{
    sync::{broadcast, mpsc, watch, Notify},
    task::JoinHandle,
    time::{Instant, MissedTickBehavior},
};

#[cfg(not(target_os = "macos"))]
use crate::ignore_policy::{IgnorePolicy, INFO_EXCLUDE};

/// A request, made from the native watcher callback, that the next batch carry
/// the resync marker. The flag is read by the batching loop; the notification
/// wakes it so the request is flushed without a polling timer.
#[derive(Default)]
struct ResyncRequest {
    requested: AtomicBool,
    wake: Notify,
}

impl ResyncRequest {
    fn request(&self) {
        self.requested.store(true, Ordering::Release);
        self.wake.notify_one();
    }

    fn take(&self) -> bool {
        self.requested.swap(false, Ordering::AcqRel)
    }

    fn is_requested(&self) -> bool {
        self.requested.load(Ordering::Acquire)
    }
}

/// Waits until `deadline`, or forever when no batch is open.
async fn until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// Window over which raw events are coalesced before broadcasting a batch.
/// It opens with the first buffered change and closes `DEBOUNCE_WINDOW`
/// later, so a change is never flushed alone just because a timer happened
/// to tick right after it.
const DEBOUNCE_WINDOW: Duration = Duration::from_millis(200);
/// How often an idle watcher checks whether it still has subscribers.
const IDLE_POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Broadcast backlog. Each item is a coalesced batch, so this is generous; a
/// subscriber that falls further behind observes `Lagged` and resyncs.
const EVENT_CHANNEL_CAPACITY: usize = 256;
/// Raw notify callbacks can outpace an async consumer during a build storm.
/// Bounding this queue keeps that storm from becoming an unbounded heap.
const INGEST_CHANNEL_CAPACITY: usize = 8192;

#[derive(Debug, Error)]
pub enum FilesystemWatcherError {
    #[error(transparent)]
    Notify(#[from] notify::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// The watcher behind a subscription could not be started, or stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("worktree watcher unavailable")]
pub struct WatcherUnavailable;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorktreeEventKind {
    Created,
    Modified,
    Deleted,
}

/// A coalesced change to a single path within a worktree.
#[derive(Debug, Clone)]
pub struct WorktreeEvent {
    pub kind: WorktreeEventKind,
    /// Path relative to the canonical worktree root, using `/` separators.
    /// Empty is the resync marker: events were lost or cannot be enumerated
    /// (the ignore policy changed), so derived state must refresh fully.
    pub relative_path: String,
    pub is_dir: bool,
}

impl WorktreeEvent {
    fn resync() -> Self {
        Self {
            kind: WorktreeEventKind::Modified,
            relative_path: String::new(),
            is_dir: true,
        }
    }

    pub fn is_resync(&self) -> bool {
        self.relative_path.is_empty()
    }
}

/// A batch of coalesced events emitted on one debounce tick. Shared via `Arc`
/// so broadcasting to many subscribers stays cheap.
pub type WorktreeEventBatch = Arc<Vec<WorktreeEvent>>;

/// Where a subscription's watcher is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readiness {
    /// Registering and taking the baseline; changes may still be missed.
    Starting,
    /// Every change from now on is delivered.
    Live,
    /// The watcher could not be started or has stopped.
    Failed,
}

/// The publishing side of one root's event stream. The watcher service owns
/// one per root; consumers' tests drive one directly.
#[derive(Clone)]
pub struct WorktreeFeed {
    events: broadcast::Sender<WorktreeEventBatch>,
    readiness: Arc<watch::Sender<Readiness>>,
    policy_generation: Arc<AtomicU64>,
}

impl Default for WorktreeFeed {
    fn default() -> Self {
        Self::new()
    }
}

impl WorktreeFeed {
    pub fn new() -> Self {
        let (events, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        Self {
            events,
            readiness: Arc::new(watch::Sender::new(Readiness::Starting)),
            policy_generation: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn subscribe(&self) -> WorktreeSubscription {
        WorktreeSubscription {
            events: self.events.subscribe(),
            readiness: self.readiness.subscribe(),
            policy_generation: self.policy_generation.clone(),
        }
    }

    pub fn set_readiness(&self, readiness: Readiness) {
        self.readiness.send_replace(readiness);
    }

    /// Deliver `batch` to every current subscriber.
    pub fn publish(&self, batch: WorktreeEventBatch) {
        // No subscribers is not an error: the watcher reaps itself.
        let _ = self.events.send(batch);
    }

    /// Record a change to the ignore policy. Must precede the publication of
    /// the batch that carries it.
    pub fn bump_policy_generation(&self) {
        self.policy_generation.fetch_add(1, Ordering::AcqRel);
    }

    pub fn subscriber_count(&self) -> usize {
        self.events.receiver_count()
    }
}

/// A consumer's handle on one root's changes. Dropping it releases the
/// consumer's share of the watcher.
pub struct WorktreeSubscription {
    events: broadcast::Receiver<WorktreeEventBatch>,
    readiness: watch::Receiver<Readiness>,
    policy_generation: Arc<AtomicU64>,
}

impl WorktreeSubscription {
    /// Wait until every later change is guaranteed to be delivered. Read the
    /// snapshot this subscription keeps fresh only after this returns `Ok`.
    pub async fn ready(&mut self) -> Result<(), WatcherUnavailable> {
        match self
            .readiness
            .wait_for(|readiness| *readiness != Readiness::Starting)
            .await
            .map(|readiness| *readiness)
        {
            Ok(Readiness::Live) => Ok(()),
            _ => Err(WatcherUnavailable),
        }
    }

    /// Whether [`ready`](Self::ready) would return `Ok` immediately.
    pub fn is_live(&self) -> bool {
        *self.readiness.borrow() == Readiness::Live
    }

    pub async fn recv(&mut self) -> Result<WorktreeEventBatch, broadcast::error::RecvError> {
        self.events.recv().await
    }

    pub fn try_recv(&mut self) -> Result<WorktreeEventBatch, broadcast::error::TryRecvError> {
        self.events.try_recv()
    }

    /// Bumped whenever the ignore policy changes, before the batch that
    /// carries the change. A consumer whose snapshot was read under an older
    /// generation must re-read what the policy decides.
    pub fn policy_generation(&self) -> u64 {
        self.policy_generation.load(Ordering::Acquire)
    }

    /// The raw batches, for notification-only consumers that keep no
    /// snapshot. The watcher stays alive while the receiver does.
    pub fn into_events(self) -> broadcast::Receiver<WorktreeEventBatch> {
        self.events
    }
}

/// Anything that hands out per-root change subscriptions.
pub trait WorktreeEventSource: Send + Sync + 'static {
    fn subscribe(&self, root: &Path) -> WorktreeSubscription;
}

struct WatcherEntry {
    feed: WorktreeFeed,
    task: JoinHandle<()>,
    id: u64,
}

/// Owns one recursive watcher per canonical worktree root and hands out
/// subscriptions. Cloning shares the same underlying registry.
#[derive(Clone, Default)]
pub struct WorktreeWatcherService {
    watchers: Arc<Mutex<HashMap<PathBuf, WatcherEntry>>>,
    next_id: Arc<AtomicU64>,
}

impl WorktreeEventSource for WorktreeWatcherService {
    fn subscribe(&self, root: &Path) -> WorktreeSubscription {
        WorktreeWatcherService::subscribe(self, root.to_path_buf())
    }
}

impl WorktreeWatcherService {
    /// Subscribe to change events for `worktree_path`. Reuses an existing
    /// watcher for the same canonical path; otherwise spins one up off-thread.
    /// Returns immediately; await [`WorktreeSubscription::ready`] before
    /// reading the state the subscription is meant to keep fresh.
    pub fn subscribe(&self, worktree_path: PathBuf) -> WorktreeSubscription {
        let canonical_root = canonicalize_lossy(&worktree_path);

        let mut watchers = self.watchers.lock().unwrap();

        // Drop a dead entry (its task exited) before reusing the slot.
        if watchers
            .get(&canonical_root)
            .is_some_and(|entry| entry.task.is_finished())
        {
            watchers.remove(&canonical_root);
        }

        if let Some(entry) = watchers.get(&canonical_root) {
            return entry.feed.subscribe();
        }

        let feed = WorktreeFeed::new();
        let subscription = feed.subscribe();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let task = self.spawn_watcher(canonical_root.clone(), id, feed.clone());
        watchers.insert(canonical_root, WatcherEntry { feed, task, id });
        subscription
    }

    fn remove_if_matching(&self, canonical_root: &Path, id: u64) {
        let mut watchers = self.watchers.lock().unwrap();
        if watchers
            .get(canonical_root)
            .is_some_and(|entry| entry.id == id)
        {
            watchers.remove(canonical_root);
        }
    }

    /// Remove the entry when nobody holds a subscription. Decided under the
    /// registry lock, so a concurrent `subscribe` either joins this watcher
    /// before the check or starts a new one after the removal.
    fn retire_if_unsubscribed(&self, canonical_root: &Path, id: u64) -> bool {
        let mut watchers = self.watchers.lock().unwrap();
        let Some(entry) = watchers.get(canonical_root) else {
            return true;
        };
        if entry.id != id {
            return true;
        }
        if entry.feed.subscriber_count() > 0 {
            return false;
        }
        watchers.remove(canonical_root);
        true
    }

    fn spawn_watcher(
        &self,
        canonical_root: PathBuf,
        id: u64,
        feed: WorktreeFeed,
    ) -> JoinHandle<()> {
        let this = self.clone();

        tokio::spawn(async move {
            let (ingest_tx, mut ingest_rx) =
                mpsc::channel::<(WorktreeEventKind, String, bool)>(INGEST_CHANNEL_CAPACITY);
            let resync = Arc::new(ResyncRequest::default());

            let build_root = canonical_root.clone();
            let callback_resync = resync.clone();
            let build_feed = feed.clone();
            let watcher = match tokio::task::spawn_blocking(move || {
                build_watcher(&build_root, ingest_tx, callback_resync, build_feed)
            })
            .await
            {
                Ok(Ok(watcher)) => watcher,
                Ok(Err(err)) => {
                    tracing::error!(
                        root = %canonical_root.display(),
                        "failed to build worktree watcher: {err}"
                    );
                    feed.set_readiness(Readiness::Failed);
                    this.remove_if_matching(&canonical_root, id);
                    return;
                }
                Err(join_err) => {
                    tracing::error!("worktree watcher build join error: {join_err}");
                    feed.set_readiness(Readiness::Failed);
                    this.remove_if_matching(&canonical_root, id);
                    return;
                }
            };
            // Keep the watcher alive for as long as this task runs.
            let _watcher = watcher;
            feed.set_readiness(Readiness::Live);

            let mut pending: HashMap<String, (WorktreeEventKind, bool)> = HashMap::new();
            // When the open batch is flushed; `None` while nothing is buffered.
            let mut flush_at: Option<Instant> = None;
            let mut idle = tokio::time::interval(IDLE_POLL_INTERVAL);
            idle.set_missed_tick_behavior(MissedTickBehavior::Skip);

            loop {
                tokio::select! {
                    received = ingest_rx.recv() => {
                        match received {
                            Some((kind, relative_path, is_dir)) => {
                                // Last write wins within the window.
                                pending.insert(relative_path, (kind, is_dir));
                                flush_at.get_or_insert_with(|| Instant::now() + DEBOUNCE_WINDOW);
                            }
                            None => break,
                        }
                    }
                    _ = resync.wake.notified() => {
                        flush_at.get_or_insert_with(|| Instant::now() + DEBOUNCE_WINDOW);
                    }
                    _ = until(flush_at) => {
                        flush_at = None;
                        let resync = resync.take();
                        if pending.is_empty() && !resync {
                            continue;
                        }
                        let mut batch: Vec<WorktreeEvent> = pending
                            .drain()
                            .map(|(relative_path, (kind, is_dir))| WorktreeEvent {
                                kind,
                                is_dir,
                                relative_path,
                            })
                            .collect();
                        if resync {
                            batch.push(WorktreeEvent::resync());
                        }
                        feed.publish(Arc::new(batch));
                    }
                    _ = idle.tick() => {
                        if pending.is_empty()
                            && !resync.is_requested()
                            && this.retire_if_unsubscribed(&canonical_root, id)
                        {
                            return;
                        }
                    }
                }
            }

            feed.set_readiness(Readiness::Failed);
            this.remove_if_matching(&canonical_root, id);
        })
    }

    #[cfg(test)]
    fn watcher_count(&self) -> usize {
        self.watchers.lock().unwrap().len()
    }
}

/// Build a recursive watcher whose callback filters ignored paths before they
/// reach the debounce buffer, forwarding survivors on `ingest_tx`. Paths a
/// policy change makes visible produced no events of their own, so a policy
/// change requests a resync.
#[cfg(not(target_os = "macos"))]
fn build_watcher(
    canonical_root: &Path,
    ingest_tx: mpsc::Sender<(WorktreeEventKind, String, bool)>,
    resync: Arc<ResyncRequest>,
    feed: WorktreeFeed,
) -> Result<RecommendedWatcher, FilesystemWatcherError> {
    let root = canonical_root.to_path_buf();
    let mut policy = IgnorePolicy::new(root.clone());

    let mut watcher = RecommendedWatcher::new(
        move |result: Result<Event, notify::Error>| {
            let event = match result {
                Ok(event) if event.need_rescan() => {
                    resync.request();
                    return;
                }
                Ok(event) => event,
                Err(_) => {
                    resync.request();
                    return;
                }
            };
            let kind = match event.kind {
                EventKind::Create(_) => WorktreeEventKind::Created,
                EventKind::Modify(_) => WorktreeEventKind::Modified,
                EventKind::Remove(_) => WorktreeEventKind::Deleted,
                // Access / Any / Other carry no actionable change.
                _ => return,
            };

            for absolute_path in event.paths {
                let Ok(relative) = absolute_path.strip_prefix(&root) else {
                    continue;
                };
                if relative.as_os_str().is_empty() {
                    continue;
                }
                if policy.note_change(&absolute_path).is_some() {
                    feed.bump_policy_generation();
                    resync.request();
                }
                // The exclude file lives under the hard-ignored `.git`; its
                // only effect is the policy change recorded above.
                if relative == Path::new(INFO_EXCLUDE) {
                    continue;
                }
                let metadata = std::fs::symlink_metadata(&absolute_path).ok();
                let is_dir = metadata.as_ref().is_some_and(|metadata| metadata.is_dir());
                // A vanished path cannot say whether it was a directory; drop
                // it only when it would be ignored either way.
                let ignored = match metadata {
                    Some(_) => policy.is_ignored(&absolute_path, is_dir),
                    None => {
                        policy.is_ignored(&absolute_path, false)
                            && policy.is_ignored(&absolute_path, true)
                    }
                };
                if ignored {
                    continue;
                }
                let relative_path = relative.to_string_lossy().replace('\\', "/");
                // Channel only closes once this watcher is dropped; ignore errors.
                if matches!(
                    ingest_tx.try_send((kind, relative_path, is_dir)),
                    Err(mpsc::error::TrySendError::Full(_))
                ) {
                    resync.request();
                }
            }
        },
        NotifyConfig::default(),
    )?;

    watcher.watch(canonical_root, RecursiveMode::Recursive)?;
    Ok(watcher)
}

#[cfg(target_os = "macos")]
fn build_watcher(
    canonical_root: &Path,
    ingest_tx: mpsc::Sender<(WorktreeEventKind, String, bool)>,
    resync: Arc<ResyncRequest>,
    feed: WorktreeFeed,
) -> Result<crate::mac_snapshot::FilteredSnapshotWatcher, FilesystemWatcherError> {
    use crate::mac_snapshot::{ChangeKind, FilteredSnapshotWatcher};

    let root = canonical_root.to_path_buf();
    let hint_root = root.clone();
    Ok(FilteredSnapshotWatcher::new(
        canonical_root,
        move |path| workspace_hint_matters(&hint_root, path),
        workspace_source::WorkspaceSource::new(root.clone(), feed),
        move |kind, path, fingerprint| {
            let Ok(relative) = path.strip_prefix(&root) else {
                return;
            };
            let relative_path = relative.to_string_lossy().replace('\\', "/");
            if relative_path.is_empty() {
                return;
            }
            let kind = match kind {
                ChangeKind::Created => WorktreeEventKind::Created,
                ChangeKind::Modified => WorktreeEventKind::Modified,
                ChangeKind::Deleted => WorktreeEventKind::Deleted,
            };
            if matches!(
                ingest_tx.try_send((kind, relative_path, fingerprint.is_dir())),
                Err(mpsc::error::TrySendError::Full(_))
            ) {
                resync.request();
            }
        },
    )?)
}

/// Runs on the native callback thread, so it only drops what can never be in
/// the snapshot: hard-ignored trees. Gitignore rules are applied by the
/// source, which caches them per directory.
#[cfg(target_os = "macos")]
fn workspace_hint_matters(root: &Path, path: &Path) -> bool {
    use crate::ignore_policy::{is_hard_ignored_name, INFO_EXCLUDE};
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    relative == Path::new(INFO_EXCLUDE)
        || !relative
            .components()
            .any(|component| is_hard_ignored_name(component.as_os_str()))
}

#[cfg(target_os = "macos")]
mod workspace_source {
    //! The worktree as the shared [`IgnorePolicy`] defines it, read one
    //! subtree at a time for the snapshot watcher.

    use std::{io, ops::ControlFlow, path::Path, path::PathBuf};

    use super::WorktreeFeed;
    use crate::ignore_policy::IgnorePolicy;
    use crate::mac_snapshot::{Fingerprint, Snapshot, SnapshotSource};

    pub(crate) struct WorkspaceSource {
        policy: IgnorePolicy,
        feed: WorktreeFeed,
    }

    impl WorkspaceSource {
        pub(crate) fn new(root: PathBuf, feed: WorktreeFeed) -> Self {
            Self {
                policy: IgnorePolicy::new(root),
                feed,
            }
        }
    }

    impl SnapshotSource for WorkspaceSource {
        fn scan(&mut self, scope: &Path) -> io::Result<Snapshot> {
            let mut snapshot = Snapshot::new();
            self.policy.walk(scope, |entry| {
                if !entry.ignored {
                    snapshot.insert(
                        entry.path.to_path_buf(),
                        Fingerprint::from_metadata(entry.metadata),
                    );
                }
                ControlFlow::Continue(())
            })?;
            Ok(snapshot)
        }

        /// A rule-file change widens the rescan to the directory the rules
        /// govern; the rescan then reports exactly the paths that appeared or
        /// disappeared under the new rules.
        fn scope(&mut self, path: &Path) -> PathBuf {
            match self.policy.note_change(path) {
                Some(owner) => {
                    self.feed.bump_policy_generation();
                    owner
                }
                None => path.to_path_buf(),
            }
        }
    }
}

fn canonicalize_lossy(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;
    use tokio::time::{sleep, timeout, Duration, Instant};

    async fn wait_for_watcher_count(service: &WorktreeWatcherService, expected: usize) {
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

    async fn live(service: &WorktreeWatcherService, root: &Path) -> WorktreeSubscription {
        let mut subscription = service.subscribe(root.to_path_buf());
        timeout(Duration::from_secs(5), subscription.ready())
            .await
            .expect("watcher must become live")
            .expect("watcher must start");
        subscription
    }

    /// Batches until one names `path`, failing after a few seconds.
    async fn events_until(
        subscription: &mut WorktreeSubscription,
        path: &str,
    ) -> Vec<WorktreeEvent> {
        let mut seen = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let batch = timeout(remaining, subscription.recv())
                .await
                .unwrap_or_else(|_| panic!("no event for {path}; saw {seen:?}"))
                .expect("watcher receiver should stay open");
            seen.extend(batch.iter().cloned());
            if seen.iter().any(|event| event.relative_path == path) {
                return seen;
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn editing_a_gitignore_rescans_its_directory_and_bumps_the_generation() {
        use crate::mac_snapshot::SnapshotSource;
        let dir = tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        for path in ["repo/venv/x", "repo/src/y"] {
            fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            fs::write(root.join(path), "source").unwrap();
        }
        let feed = WorktreeFeed::new();
        let subscription = feed.subscribe();
        let mut source = workspace_source::WorkspaceSource::new(root.clone(), feed);
        assert!(source
            .scan(&root)
            .unwrap()
            .contains_key(&root.join("repo/venv/x")));
        fs::write(root.join("repo/.gitignore"), "venv/\n").unwrap();
        let scope = source.scope(&root.join("repo/.gitignore"));
        assert_eq!(scope, root.join("repo"));
        assert_eq!(subscription.policy_generation(), 1);
        let rescanned = source.scan(&scope).unwrap();
        assert!(!rescanned.contains_key(&root.join("repo/venv/x")));
        assert!(rescanned.contains_key(&root.join("repo/src/y")));
        assert_eq!(source.scope(&root.join(".git/info/exclude")), root);
        assert_eq!(
            source.scope(&root.join("repo/src/y")),
            root.join("repo/src/y")
        );
        assert_eq!(subscription.policy_generation(), 2);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn only_hard_ignored_trees_are_dropped_on_the_callback_thread() {
        let root = Path::new("/w");
        assert!(workspace_hint_matters(root, Path::new("/w/src/main.rs")));
        assert!(workspace_hint_matters(
            root,
            Path::new("/w/.git/info/exclude")
        ));
        assert!(!workspace_hint_matters(root, Path::new("/w/.git/index")));
        assert!(!workspace_hint_matters(
            root,
            Path::new("/w/app/node_modules/x")
        ));
        assert!(!workspace_hint_matters(root, Path::new("/elsewhere/x")));
    }

    #[tokio::test]
    async fn watchers_are_shared_per_path_and_reaped_when_unsubscribed() {
        let service = WorktreeWatcherService::default();
        let dir = tempdir().unwrap();

        let first = live(&service, dir.path()).await;
        let second = live(&service, dir.path()).await;
        assert_eq!(service.watcher_count(), 1);

        drop(first);
        drop(second);

        wait_for_watcher_count(&service, 0).await;
    }

    /// The ready barrier: a change made right after `ready` returns is
    /// delivered, with no warm-up probing.
    #[tokio::test]
    async fn a_change_after_ready_is_always_delivered() {
        let service = WorktreeWatcherService::default();
        let dir = tempdir().unwrap();
        let mut subscription = live(&service, dir.path()).await;
        fs::write(dir.path().join("first.txt"), "one").unwrap();
        events_until(&mut subscription, "first.txt").await;

        // A subscriber joining a live watcher is ready at once.
        let mut joined = service.subscribe(dir.path().to_path_buf());
        assert!(joined.is_live());
        fs::write(dir.path().join("second.txt"), "two").unwrap();
        events_until(&mut joined, "second.txt").await;
    }

    #[tokio::test]
    async fn a_root_that_cannot_be_watched_is_reported_unavailable() {
        let service = WorktreeWatcherService::default();
        let dir = tempdir().unwrap();
        let mut subscription = service.subscribe(dir.path().join("missing"));
        let outcome = timeout(Duration::from_secs(5), subscription.ready())
            .await
            .expect("readiness must settle");
        assert_eq!(outcome, Err(WatcherUnavailable));
        assert!(!subscription.is_live());
    }

    #[tokio::test]
    async fn emits_changes_only_for_the_matching_worktree() {
        let service = WorktreeWatcherService::default();
        let dir1 = tempdir().unwrap();
        let dir2 = tempdir().unwrap();

        let mut rx1 = live(&service, dir1.path()).await;
        let mut rx2 = live(&service, dir2.path()).await;

        fs::write(dir1.path().join("alpha.txt"), "hello").unwrap();

        let events = events_until(&mut rx1, "alpha.txt").await;
        assert!(events.iter().any(|e| e.relative_path == "alpha.txt"
            && matches!(
                e.kind,
                WorktreeEventKind::Created | WorktreeEventKind::Modified
            )));

        assert!(
            timeout(Duration::from_millis(400), rx2.recv())
                .await
                .is_err(),
            "worktree 2 unexpectedly received an event from worktree 1"
        );
    }

    #[tokio::test]
    async fn ignored_directories_do_not_produce_events() {
        let service = WorktreeWatcherService::default();
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("node_modules/pkg")).unwrap();
        fs::create_dir_all(dir.path().join("target/debug")).unwrap();
        fs::create_dir_all(dir.path().join(".git")).unwrap();
        fs::create_dir_all(dir.path().join("generated")).unwrap();
        fs::write(dir.path().join(".gitignore"), "generated/\n").unwrap();

        let mut rx = live(&service, dir.path()).await;

        // Churn inside ignored directories: must be filtered out entirely.
        fs::write(dir.path().join("node_modules/pkg/index.js"), "x").unwrap();
        fs::write(dir.path().join("target/debug/app"), "bin").unwrap();
        fs::write(dir.path().join(".git/index"), "idx").unwrap();
        fs::write(dir.path().join("generated/out.rs"), "x").unwrap();

        // A real source change still comes through on the same watcher.
        fs::write(dir.path().join("main.rs"), "fn main() {}").unwrap();
        let events = events_until(&mut rx, "main.rs").await;
        assert!(
            events.iter().all(|e| e.relative_path == "main.rs"),
            "ignored churn must not be forwarded, got {events:?}"
        );
    }

    /// One policy decides visibility on every OS, and a change to it is
    /// observed: once a directory is no longer ignored, its later changes are
    /// delivered, and the policy generation moved before that.
    #[tokio::test]
    async fn unignoring_a_directory_delivers_its_later_changes() {
        let service = WorktreeWatcherService::default();
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("generated")).unwrap();
        fs::write(dir.path().join(".gitignore"), "generated/\n").unwrap();
        let mut subscription = live(&service, dir.path()).await;
        assert_eq!(subscription.policy_generation(), 0);

        fs::write(dir.path().join(".gitignore"), "# nothing ignored\n").unwrap();
        events_until(&mut subscription, ".gitignore").await;
        assert!(subscription.policy_generation() > 0);

        fs::write(dir.path().join("generated/out.rs"), "x").unwrap();
        events_until(&mut subscription, "generated/out.rs").await;
    }

    #[tokio::test]
    async fn rapid_writes_are_coalesced_into_a_batch() {
        let service = WorktreeWatcherService::default();
        let dir = tempdir().unwrap();

        let mut rx = live(&service, dir.path()).await;

        for i in 0..5 {
            fs::write(dir.path().join(format!("file_{i}.txt")), "data").unwrap();
        }

        let batch = timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("expected a watcher event batch")
            .expect("watcher receiver should stay open");
        // All five distinct files should arrive coalesced; at minimum several
        // share one batch rather than each forcing its own notification.
        let distinct = batch
            .iter()
            .map(|e| e.relative_path.as_str())
            .collect::<std::collections::HashSet<_>>();
        assert!(
            distinct.len() >= 2,
            "expected rapid writes to coalesce, got {distinct:?}"
        );
    }
}
