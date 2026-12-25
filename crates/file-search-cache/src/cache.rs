//! Per-root name indexes kept fresh by the roots' own watcher subscriptions.
//!
//! Freshness model:
//! - Each cached root owns a listener holding its worktree (and git state)
//!   subscription. The listener only records what changed into the root's
//!   dirty state and wakes the worker; it never touches the filesystem.
//! - The dirty state is the source of truth for pending work. The wake-up
//!   signal carries nothing, so it can never overflow and lose a change.
//!   A build takes the dirty state when it starts; anything recorded while it
//!   runs stays dirty and is built next.
//! - Every stat, frontmatter read, walk and revwalk runs on a bounded blocking
//!   worker.
//! - A root's first build starts only once its watcher is live, so a change
//!   during the walk is recorded, not lost.
//! - Roots are kept least-recently-used within a byte and a root budget.
//!   Evicting a root drops its subscriptions; a root that disappeared from
//!   disk is purged by its next build.

use std::{
    collections::{BTreeSet, HashMap},
    hash::BuildHasher,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};

use filesystem::{
    GitStateEventKind, GitStateSubscription, GitStateWatcherService, WorktreeEventKind,
    WorktreeEventSource, WorktreeSubscription,
};
use tokio::{
    sync::{broadcast::error::RecvError, watch, Notify, Semaphore},
    task::JoinHandle,
    time::Instant,
};
use tracing::{info, warn};

use crate::{
    changes_require_rebuild, collect_file_stats, walk_index, FileStats, RepoIndex,
    BUILD_CONCURRENCY, HISTORY_MAX_DELAY, HISTORY_QUIET_PERIOD,
};

/// Estimated bytes of indexes kept across all roots.
const MAX_CACHED_BYTES: usize = 256 * 1024 * 1024;
/// Roots kept at once. Each holds a worktree and a git state subscription.
const MAX_CACHED_ROOTS: usize = 32;
/// Modified paths a root records for an individual check before a walk is
/// the cheaper way to catch up. Past it the walk subsumes the checks.
const MAX_PENDING_CHECKS: usize = 1024;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pub(crate) max_bytes: usize,
    pub(crate) max_roots: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: MAX_CACHED_BYTES,
            max_roots: MAX_CACHED_ROOTS,
        }
    }
}

/// A deferred history rebuild for one root, waiting for HEAD to settle.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DeferredHistory {
    first: Instant,
    last: Instant,
}

impl DeferredHistory {
    fn new(at: Instant) -> Self {
        Self {
            first: at,
            last: at,
        }
    }

    fn note(&mut self, at: Instant) {
        self.last = self.last.max(at);
    }

    pub(crate) fn due(&self) -> Instant {
        (self.last + HISTORY_QUIET_PERIOD).min(self.first + HISTORY_MAX_DELAY)
    }
}

/// Work a root's index does not reflect yet.
#[derive(Default, Debug)]
pub(crate) struct Dirty {
    /// The name side must be re-walked.
    walk: bool,
    /// Modified paths that change the name side only if they were renamed
    /// away, are new, or changed their aliases. Checked on a blocking worker.
    checks: BTreeSet<String>,
    /// HEAD moved; rebuilt once it settles.
    history: Option<DeferredHistory>,
}

impl Dirty {
    fn walk(&mut self) {
        self.walk = true;
        self.checks.clear();
    }

    fn check(&mut self, path: String) {
        if self.walk {
            return;
        }
        if self.checks.len() >= MAX_PENDING_CHECKS {
            self.walk();
            return;
        }
        self.checks.insert(path);
    }

    fn history(&mut self, at: Instant) {
        match &mut self.history {
            Some(deferred) => deferred.note(at),
            None => self.history = Some(DeferredHistory::new(at)),
        }
    }
}

/// What a build is asked to do.
#[derive(Debug, Default)]
pub(crate) struct Job {
    walk: bool,
    history: bool,
    checks: Vec<String>,
}

pub(crate) enum Outcome {
    Built(RepoIndex),
    Unchanged,
    /// The root no longer exists.
    Missing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Watch {
    /// The subscription is not live yet; the first build waits.
    Starting,
    Live,
    /// No watcher could be kept; every read revalidates in the background.
    Unwatched,
}

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) struct Root {
    index: Option<Arc<RepoIndex>>,
    name_revision: u64,
    bytes: usize,
    watch: Watch,
    pub(crate) dirty: Dirty,
    building: bool,
    last_used: u64,
    /// Owns the root's subscriptions; dropping the root ends them.
    _listener: Option<AbortOnDrop>,
}

impl Root {
    fn new(listener: Option<AbortOnDrop>) -> Self {
        Self {
            index: None,
            name_revision: 0,
            bytes: 0,
            watch: Watch::Starting,
            dirty: Dirty::default(),
            building: false,
            last_used: 0,
            _listener: listener,
        }
    }

    /// Take the work that is ready to build at `now`, or `None`. The taken
    /// dirty state is cleared; changes recorded later stay for the next job.
    fn take_job(&mut self, now: Instant) -> Option<Job> {
        if self.building || self.watch == Watch::Starting {
            return None;
        }
        let history_due = self
            .dirty
            .history
            .is_some_and(|deferred| deferred.due() <= now);
        let job = if self.index.is_none() {
            // A first build walks and reads history; it serves everything.
            self.dirty = Dirty::default();
            Job {
                walk: true,
                history: true,
                checks: Vec::new(),
            }
        } else {
            if !self.dirty.walk && self.dirty.checks.is_empty() && !history_due {
                return None;
            }
            let job = Job {
                walk: std::mem::take(&mut self.dirty.walk),
                history: history_due,
                checks: std::mem::take(&mut self.dirty.checks).into_iter().collect(),
            };
            if history_due {
                self.dirty.history = None;
            }
            job
        };
        self.building = true;
        Some(job)
    }
}

#[derive(Default)]
pub(crate) struct Roots {
    pub(crate) map: HashMap<PathBuf, Root>,
    clock: u64,
}

impl Roots {
    // Opaque for this cache's lifetime, including eviction and re-entry.
    // Never publish paths or make an unwatched, read-triggered walk feed itself.
    fn version(&self, path: &Path, root: &Root) -> Option<(u64, u64)> {
        (root.watch == Watch::Live && root.index.is_some())
            .then(|| (self.map.hasher().hash_one(path), root.name_revision))
    }

    fn touch(&mut self, repo: &Path) -> Option<&mut Root> {
        self.clock += 1;
        let clock = self.clock;
        let root = self.map.get_mut(repo)?;
        root.last_used = clock;
        Some(root)
    }

    fn total_bytes(&self) -> usize {
        self.map.values().map(|root| root.bytes).sum()
    }

    /// Drop least-recently-used roots until the budget holds. Roots being
    /// built or still waiting for their first index are kept: a reader is
    /// waiting on them. `keep` is never evicted.
    fn evict(&mut self, limits: Limits, keep: &Path) {
        while self.total_bytes() > limits.max_bytes || self.map.len() > limits.max_roots {
            let victim = self
                .map
                .iter()
                .filter(|(path, root)| {
                    path.as_path() != keep && !root.building && root.index.is_some()
                })
                .min_by_key(|(_, root)| root.last_used)
                .map(|(path, _)| path.clone());
            let Some(victim) = victim else {
                return;
            };
            info!(root = %victim.display(), "evicting name index");
            self.map.remove(&victim);
        }
    }
}

pub(crate) struct Shared {
    pub(crate) roots: Mutex<Roots>,
    wake: Notify,
    built: watch::Sender<u64>,
    worktree_events: Arc<dyn WorktreeEventSource>,
    git_state: GitStateWatcherService,
    limiter: Arc<Semaphore>,
    limits: Limits,
}

enum Lookup {
    Ready(Arc<RepoIndex>),
    Pending,
    Absent,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, Roots> {
        self.roots.lock().expect("search roots poisoned")
    }

    /// The root's index, registering the root on first use when `create`.
    fn lookup(self: &Arc<Self>, repo: &Path, create: bool) -> Lookup {
        let mut roots = self.lock();
        if let Some(root) = roots.touch(repo) {
            if root.watch == Watch::Unwatched {
                root.dirty.walk();
                self.wake.notify_one();
            }
            return match &root.index {
                Some(index) => Lookup::Ready(index.clone()),
                None => Lookup::Pending,
            };
        }
        if !create {
            return Lookup::Absent;
        }
        let listener = self.spawn_listener(repo);
        roots
            .map
            .insert(repo.to_path_buf(), Root::new(Some(listener)));
        roots.touch(repo);
        roots.evict(self.limits, repo);
        drop(roots);
        self.wake.notify_one();
        Lookup::Pending
    }

    fn spawn_listener(self: &Arc<Self>, repo: &Path) -> AbortOnDrop {
        let files = self.worktree_events.subscribe(repo);
        AbortOnDrop(tokio::spawn(listen(
            Arc::downgrade(self),
            repo.to_path_buf(),
            files,
            self.git_state.clone(),
        )))
    }

    /// Record a change for `repo`, if it is cached, and wake the worker.
    pub(crate) fn record(&self, repo: &Path, change: impl FnOnce(&mut Root)) {
        let mut roots = self.lock();
        let Some(root) = roots.map.get_mut(repo) else {
            return;
        };
        change(root);
        drop(roots);
        self.wake.notify_one();
    }

    pub(crate) fn note_history(&self, repo: &Path) {
        self.record(repo, |root| root.dirty.history(Instant::now()));
    }

    /// Start every job that is ready; return when the next deferred history
    /// falls due.
    fn dispatch(self: &Arc<Self>) -> Option<Instant> {
        let now = Instant::now();
        let mut jobs = Vec::new();
        let mut next_due: Option<Instant> = None;
        {
            let mut roots = self.lock();
            for (repo, root) in roots.map.iter_mut() {
                if let Some(job) = root.take_job(now) {
                    jobs.push((repo.clone(), job, root.index.clone()));
                }
                if !root.building {
                    if let Some(due) = root.dirty.history.map(|deferred| deferred.due()) {
                        next_due = Some(next_due.map_or(due, |next| next.min(due)));
                    }
                }
            }
        }
        for (repo, job, current) in jobs {
            let shared = self.clone();
            tokio::spawn(async move {
                let permit = shared.limiter.clone().acquire_owned().await;
                let build_repo = repo.clone();
                let outcome =
                    tokio::task::spawn_blocking(move || run_job(&build_repo, job, current)).await;
                drop(permit);
                shared.finish(&repo, outcome);
            });
        }
        next_due
    }

    fn finish(&self, repo: &Path, outcome: Result<Outcome, tokio::task::JoinError>) {
        let mut roots = self.lock();
        let Some(root) = roots.map.get_mut(repo) else {
            // Evicted while building; nobody is waiting for it.
            return;
        };
        root.building = false;
        match outcome {
            Ok(Outcome::Built(index)) => {
                if root
                    .index
                    .as_ref()
                    .is_none_or(|old| !Arc::ptr_eq(&old.names, &index.names))
                {
                    static NEXT: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(1);
                    root.name_revision = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                root.bytes = index.estimated_bytes();
                root.index = Some(Arc::new(index));
                roots.evict(self.limits, repo);
            }
            Ok(Outcome::Unchanged) => {}
            Ok(Outcome::Missing) => {
                info!(root = %repo.display(), "root is gone; dropping its name index");
                roots.map.remove(repo);
            }
            Err(error) => {
                warn!(root = %repo.display(), %error, "index build failed");
                if root.index.is_none() {
                    // Answer "nothing here" rather than leave readers waiting.
                    root.index = Some(Arc::new(RepoIndex::new(
                        Vec::new(),
                        Arc::new(FileStats::new()),
                    )));
                }
            }
        }
        drop(roots);
        self.built.send_modify(|generation| *generation += 1);
        self.wake.notify_one();
    }

    fn set_watch(&self, repo: &Path, watch: Watch) {
        self.record(repo, |root| {
            root.watch = watch;
            if watch == Watch::Unwatched && root.index.is_some() {
                root.dirty.walk();
            }
        });
    }
}

/// Produce what `job` asks for, reusing the untouched side of `current`.
/// Runs on a blocking worker: it stats, reads frontmatter and walks.
fn run_job(repo: &Path, job: Job, current: Option<Arc<RepoIndex>>) -> Outcome {
    if !repo.is_dir() {
        return Outcome::Missing;
    }
    let started = std::time::Instant::now();
    let walk = job.walk
        || current.is_none()
        || current
            .as_ref()
            .is_some_and(|index| changes_require_rebuild(index, repo, &job.checks));
    let history = job.history || current.is_none();
    let index = match (walk, history, current) {
        (false, false, _) => return Outcome::Unchanged,
        (false, true, Some(current)) => current.with_stats(Arc::new(collect_file_stats(repo))),
        (true, false, Some(current)) => {
            RepoIndex::from_walk(walk_index(repo), current.stats.clone())
        }
        _ => RepoIndex::from_walk(walk_index(repo), Arc::new(collect_file_stats(repo))),
    };
    info!(
        repo = %repo.display(),
        walk,
        history,
        entries = index.files().len(),
        overflowed = index.is_overflowed(),
        elapsed_ms = started.elapsed().as_millis(),
        "built name index"
    );
    Outcome::Built(index)
}

/// Translate one root's subscriptions into dirty state. Does no I/O of its
/// own beyond resolving the git dir off the async workers.
async fn listen(
    shared: Weak<Shared>,
    repo: PathBuf,
    mut files: WorktreeSubscription,
    git_state: GitStateWatcherService,
) {
    let mut git: Option<GitStateSubscription> = tokio::task::spawn_blocking({
        let repo = repo.clone();
        move || git_state.subscribe(&repo)
    })
    .await
    .ok()
    .flatten();

    let live = subscriptions_ready(&mut files, &mut git).await;
    let mut policy_generation = files.policy_generation();
    {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        shared.set_watch(&repo, if live { Watch::Live } else { Watch::Unwatched });
    }
    if !live {
        return;
    }

    loop {
        tokio::select! {
            received = files.recv() => {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                match received {
                    Ok(batch) => {
                        let generation = files.policy_generation();
                        let policy_changed = generation != policy_generation;
                        policy_generation = generation;
                        shared.record(&repo, |root| {
                            if policy_changed {
                                root.dirty.walk();
                            }
                            for event in batch.iter() {
                                match event.kind {
                                    _ if event.is_resync() => root.dirty.walk(),
                                    WorktreeEventKind::Created | WorktreeEventKind::Deleted => {
                                        root.dirty.walk()
                                    }
                                    WorktreeEventKind::Modified => {
                                        root.dirty.check(event.relative_path.clone())
                                    }
                                }
                            }
                        });
                    }
                    Err(RecvError::Lagged(_)) => shared.record(&repo, |root| root.dirty.walk()),
                    Err(RecvError::Closed) => {
                        shared.set_watch(&repo, Watch::Unwatched);
                        return;
                    }
                }
            }
            received = recv_git(&mut git) => {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                match received {
                    Ok(batch) => {
                        let moved = git.as_ref().is_some_and(|subscription| {
                            subscription
                                .relevant_kinds(&batch)
                                .contains(&GitStateEventKind::HeadMoved)
                        });
                        if moved {
                            shared.note_history(&repo);
                        }
                    }
                    // Events were dropped; assume HEAD may have moved.
                    Err(RecvError::Lagged(_)) => shared.note_history(&repo),
                    Err(RecvError::Closed) => git = None,
                }
            }
        }
    }
}

/// A cold index snapshot must follow registration of both change sources.
/// Events already queued while either source starts remain with the subscriber.
async fn subscriptions_ready(
    files: &mut WorktreeSubscription,
    git: &mut Option<GitStateSubscription>,
) -> bool {
    if files.ready().await.is_err() {
        return false;
    }
    match git {
        Some(subscription) => subscription.ready().await.is_ok(),
        None => true,
    }
}

/// Await the git receiver, or pend forever for a root without one.
async fn recv_git(
    git: &mut Option<GitStateSubscription>,
) -> Result<filesystem::GitStateEventBatch, RecvError> {
    match git {
        Some(subscription) => subscription.receiver.recv().await,
        None => std::future::pending().await,
    }
}

/// Per-root name indexes with watcher-driven freshness.
///
/// Reads never touch the filesystem or git: a warm index is served as-is, and
/// stays served while a rebuild runs in the background. A cold read waits for
/// the first build instead of answering from a directory walk, so warm and
/// cold callers can never disagree about what a name resolves to.
pub struct FileSearchCache {
    pub(crate) shared: Arc<Shared>,
    worker: JoinHandle<()>,
}

impl Drop for FileSearchCache {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

impl FileSearchCache {
    /// A cache whose roots subscribe to `worktree_events` for file changes
    /// and to `git_state` for HEAD moves.
    pub fn new(
        worktree_events: Arc<dyn WorktreeEventSource>,
        git_state: GitStateWatcherService,
    ) -> Self {
        Self::with_limits(worktree_events, git_state, Limits::default())
    }

    pub(crate) fn with_limits(
        worktree_events: Arc<dyn WorktreeEventSource>,
        git_state: GitStateWatcherService,
        limits: Limits,
    ) -> Self {
        let (built, _) = watch::channel(0u64);
        let shared = Arc::new(Shared {
            roots: Mutex::new(Roots::default()),
            wake: Notify::new(),
            built,
            worktree_events,
            git_state,
            limiter: Arc::new(Semaphore::new(BUILD_CONCURRENCY)),
            limits,
        });
        let worker = tokio::spawn(work(shared.clone()));
        Self { shared, worker }
    }

    /// Bumped after every finished build.
    pub fn subscribe_updates(&self) -> watch::Receiver<u64> {
        self.shared.built.subscribe()
    }

    #[cfg(test)]
    pub(crate) fn cached(&self, repo_path: &Path) -> Option<Arc<RepoIndex>> {
        self.shared.lock().map.get(repo_path)?.index.clone()
    }

    /// The root's index, building it first if this is the root's first
    /// request. Waits only for a cold build; a stale index is returned
    /// immediately while its rebuild runs. A root that does not exist
    /// answers with an empty index.
    pub async fn index(&self, repo_path: &Path) -> Arc<RepoIndex> {
        let mut built = self.shared.built.subscribe();
        let mut requested = false;
        loop {
            // Mark the current generation seen *before* the lookup so a build
            // that lands between the lookup and the wait still wakes us.
            built.borrow_and_update();
            match self.shared.lookup(repo_path, !requested) {
                Lookup::Ready(index) => return index,
                Lookup::Pending => requested = true,
                Lookup::Absent => break,
            }
            if built.changed().await.is_err() {
                break;
            }
        }
        Arc::new(RepoIndex::new(Vec::new(), Arc::new(FileStats::new())))
    }

    /// Pair the exact name lookup snapshot with its notification version.
    pub async fn probe_index(&self, path: &Path) -> (Arc<RepoIndex>, Option<(u64, u64)>) {
        let fallback = self.index(path).await;
        let roots = self.shared.lock();
        if let Some(root) = roots.map.get(path) {
            if let Some(index) = &root.index {
                return (index.clone(), roots.version(path, root));
            }
        }
        (fallback, None)
    }

    /// Snapshot only resident indexes. Observing never starts or touches a walk.
    pub fn name_versions(&self) -> HashMap<u64, u64> {
        let roots = self.shared.lock();
        roots
            .map
            .iter()
            .filter_map(|(path, root)| roots.version(path, root))
            .collect()
    }

    /// Build the root's index ahead of its first request.
    pub fn warm(&self, repo_path: &Path) {
        self.shared.lookup(repo_path, true);
    }
}

async fn work(shared: Arc<Shared>) {
    loop {
        let next_due = shared.dispatch();
        tokio::select! {
            () = shared.wake.notified() => {}
            () = tokio::time::sleep_until(next_due.unwrap_or_else(Instant::now)),
                if next_due.is_some() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use filesystem::{Readiness, WorktreeEvent, WorktreeFeed};
    use std::fs;
    use tempfile::TempDir;

    fn secs(n: u64) -> std::time::Duration {
        std::time::Duration::from_secs(n)
    }

    /// Feeds per root, live unless a test starts one itself.
    #[derive(Default)]
    struct Feeds {
        feeds: Mutex<HashMap<PathBuf, WorktreeFeed>>,
    }

    impl Feeds {
        fn feed(&self, root: &Path) -> WorktreeFeed {
            self.feeds
                .lock()
                .unwrap()
                .entry(root.to_path_buf())
                .or_insert_with(|| {
                    let feed = WorktreeFeed::new();
                    feed.set_readiness(Readiness::Live);
                    feed
                })
                .clone()
        }

        fn starting(&self, root: &Path) -> WorktreeFeed {
            let feed = WorktreeFeed::new();
            self.feeds
                .lock()
                .unwrap()
                .insert(root.to_path_buf(), feed.clone());
            feed
        }
    }

    impl WorktreeEventSource for Feeds {
        fn subscribe(&self, root: &Path) -> WorktreeSubscription {
            self.feed(root).subscribe()
        }
    }

    fn cache_with(feeds: &Arc<Feeds>, limits: Limits) -> FileSearchCache {
        FileSearchCache::with_limits(feeds.clone(), GitStateWatcherService::default(), limits)
    }

    fn write(dir: &Path, rel: &str) {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "x").unwrap();
    }

    fn publish(feed: &WorktreeFeed, kind: WorktreeEventKind, path: &str) {
        feed.publish(Arc::new(vec![WorktreeEvent {
            kind,
            relative_path: path.to_string(),
            is_dir: false,
        }]));
    }

    async fn wait_until(cache: &FileSearchCache, mut done: impl FnMut() -> bool) {
        let mut updates = cache.subscribe_updates();
        tokio::time::timeout(secs(10), async {
            loop {
                updates.borrow_and_update();
                if done() {
                    return;
                }
                updates.changed().await.unwrap();
            }
        })
        .await
        .expect("condition never held");
    }

    async fn resolves(cache: &FileSearchCache, root: &Path, name: &str) -> bool {
        let index = cache.index(root).await;
        crate::resolve_name_in_index(&index, name).is_some()
    }

    async fn eventually_resolves(cache: &FileSearchCache, root: &Path, name: &str) {
        tokio::time::timeout(secs(10), async {
            let mut updates = cache.subscribe_updates();
            loop {
                updates.borrow_and_update();
                if resolves(cache, root, name).await {
                    return;
                }
                updates.changed().await.unwrap();
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{name} never resolved"));
    }

    #[test]
    fn deferred_history_waits_for_a_quiet_period_and_is_capped() {
        let start = Instant::now();
        let mut deferred = DeferredHistory::new(start);
        deferred.note(start + secs(4));
        assert_eq!(deferred.due(), start + secs(4) + HISTORY_QUIET_PERIOD);
        for second in (0..=55).step_by(5) {
            deferred.note(start + secs(second));
        }
        assert_eq!(deferred.due(), start + HISTORY_MAX_DELAY);
    }

    /// A change recorded while a build runs is not consumed by that build:
    /// the dirty state survives until a later job takes it.
    #[test]
    fn a_change_recorded_during_a_build_is_built_next() {
        let now = Instant::now();
        let mut root = Root::new(None);
        root.watch = Watch::Live;
        root.index = Some(Arc::new(RepoIndex::new(
            Vec::new(),
            Arc::new(FileStats::new()),
        )));
        root.dirty.walk();
        let first = root.take_job(now).expect("dirty root has a job");
        assert!(first.walk);
        root.dirty.check("notes/a.md".into());
        assert!(root.take_job(now).is_none(), "one build at a time");
        root.building = false;
        let second = root
            .take_job(now)
            .expect("the later change is still pending");
        assert_eq!(second.checks, vec!["notes/a.md".to_string()]);
        root.building = false;
        assert!(root.take_job(now).is_none());
    }

    /// Too many pending checks turn into a walk; nothing is dropped.
    #[test]
    fn pending_checks_past_the_cap_become_a_walk() {
        let mut dirty = Dirty::default();
        for n in 0..=MAX_PENDING_CHECKS {
            dirty.check(format!("{n}.md"));
        }
        assert!(dirty.walk);
        assert!(dirty.checks.is_empty());
    }

    #[test]
    fn a_root_waits_for_its_watcher_before_its_first_build() {
        let now = Instant::now();
        let mut root = Root::new(None);
        assert!(root.take_job(now).is_none());
        root.watch = Watch::Live;
        let job = root.take_job(now).unwrap();
        assert!(job.walk && job.history);
    }

    #[test]
    fn history_is_built_only_once_due() {
        let now = Instant::now();
        let mut root = Root::new(None);
        root.watch = Watch::Live;
        root.index = Some(Arc::new(RepoIndex::new(
            Vec::new(),
            Arc::new(FileStats::new()),
        )));
        root.dirty.history(now);
        assert!(root.take_job(now).is_none());
        let job = root.take_job(now + HISTORY_QUIET_PERIOD).unwrap();
        assert!(job.history && !job.walk);
        assert!(root.dirty.history.is_none());
    }

    #[tokio::test]
    async fn a_created_file_is_indexed_and_reads_never_wait_for_a_rebuild() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "docs/note.md");
        let feeds = Arc::new(Feeds::default());
        let cache = cache_with(&feeds, Limits::default());
        assert!(resolves(&cache, dir.path(), "note").await);

        let (_, before) = cache.probe_index(dir.path()).await;
        let (id, version) = before.unwrap();
        assert_eq!(cache.name_versions()[&id], version);
        write(dir.path(), "docs/other.md");
        publish(
            &feeds.feed(dir.path()),
            WorktreeEventKind::Created,
            "docs/other.md",
        );
        let served = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            cache.index(dir.path()),
        )
        .await
        .expect("a warm root answers without waiting for its rebuild");
        assert!(crate::resolve_name_in_index(&served, "note").is_some());
        eventually_resolves(&cache, dir.path(), "other").await;
        assert!(cache.name_versions()[&id] > version);
    }

    /// The first build of a root starts only once its watcher is live, so
    /// a file written while the watcher starts is part of it.
    #[tokio::test]
    async fn a_cold_read_waits_for_the_watcher() {
        let dir = TempDir::new().unwrap();
        let feeds = Arc::new(Feeds::default());
        let feed = feeds.starting(dir.path());
        let cache = Arc::new(cache_with(&feeds, Limits::default()));
        let reader = tokio::spawn({
            let cache = cache.clone();
            let root = dir.path().to_path_buf();
            async move { cache.index(&root).await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(!reader.is_finished(), "no build before the watcher is live");
        write(dir.path(), "early.md");
        feed.set_readiness(Readiness::Live);
        let index = tokio::time::timeout(secs(10), reader)
            .await
            .unwrap()
            .unwrap();
        assert!(crate::resolve_name_in_index(&index, "early").is_some());
    }

    #[tokio::test]
    async fn startup_waits_for_git_and_retains_a_head_change_before_live() {
        use filesystem::{GitEventScope, GitStateEvent};
        use std::{
            future::{poll_fn, Future},
            task::Poll,
        };
        use tokio::sync::broadcast;

        let feed = WorktreeFeed::new();
        feed.set_readiness(Readiness::Live);
        let mut files = feed.subscribe();
        let (events, receiver) = broadcast::channel(4);
        let (readiness, ready) = watch::channel(Readiness::Starting);
        let git_dir = PathBuf::from("/repo/.git");
        let mut git = Some(GitStateSubscription {
            git_dir: git_dir.clone(),
            common_dir: git_dir.clone(),
            receiver,
            readiness: ready,
        });
        let mut startup = Box::pin(subscriptions_ready(&mut files, &mut git));
        poll_fn(|cx| {
            assert!(
                startup.as_mut().poll(cx).is_pending(),
                "a live file watcher alone cannot admit the first index build"
            );
            Poll::Ready(())
        })
        .await;
        events
            .send(Arc::new(vec![GitStateEvent {
                kind: GitStateEventKind::HeadMoved,
                scope: GitEventScope::Worktree(git_dir),
                ref_name: None,
            }]))
            .unwrap();
        readiness.send_replace(Readiness::Live);
        assert!(startup.await);
        let git = git.as_mut().unwrap();
        let batch = git.receiver.recv().await.unwrap();
        assert!(git
            .relevant_kinds(&batch)
            .contains(&GitStateEventKind::HeadMoved));
    }

    #[tokio::test]
    async fn failed_git_registration_cannot_mark_a_root_live() {
        let feed = WorktreeFeed::new();
        feed.set_readiness(Readiness::Live);
        let mut files = feed.subscribe();
        let (_events, receiver) = tokio::sync::broadcast::channel(1);
        let (_readiness, ready) = watch::channel(Readiness::Failed);
        let mut git = Some(GitStateSubscription {
            git_dir: PathBuf::from("/repo/.git"),
            common_dir: PathBuf::from("/repo/.git"),
            receiver,
            readiness: ready,
        });
        assert!(!subscriptions_ready(&mut files, &mut git).await);
    }

    /// A note's aliases are part of the index: an edit that changes them is
    /// checked on a worker and re-walks; a body edit does not.
    #[tokio::test]
    async fn an_alias_edit_rebuilds_and_a_body_edit_does_not() {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join("note.md"),
            "---\naliases: [first]\n---\nbody",
        )
        .unwrap();
        let feeds = Arc::new(Feeds::default());
        let cache = cache_with(&feeds, Limits::default());
        assert!(resolves(&cache, dir.path(), "first").await);
        let feed = feeds.feed(dir.path());
        let before = cache.index(dir.path()).await;

        let mut updates = cache.subscribe_updates();
        updates.borrow_and_update();
        fs::write(
            dir.path().join("note.md"),
            "---\naliases: [first]\n---\nedited",
        )
        .unwrap();
        publish(&feed, WorktreeEventKind::Modified, "note.md");
        tokio::time::timeout(secs(10), updates.changed())
            .await
            .unwrap()
            .unwrap();
        assert!(
            Arc::ptr_eq(&before, &cache.index(dir.path()).await),
            "a body edit keeps the index"
        );

        fs::write(
            dir.path().join("note.md"),
            "---\naliases: [second]\n---\nedited",
        )
        .unwrap();
        publish(&feed, WorktreeEventKind::Modified, "note.md");
        eventually_resolves(&cache, dir.path(), "second").await;
    }

    /// A policy change re-walks, whatever path carried it.
    #[tokio::test]
    async fn a_policy_generation_change_rewalks() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "generated/out.md");
        fs::write(dir.path().join(".gitignore"), "generated/\n").unwrap();
        let feeds = Arc::new(Feeds::default());
        let cache = cache_with(&feeds, Limits::default());
        let index = cache.index(dir.path()).await;
        assert!(crate::resolve_name_in_index(&index, "out").is_none());

        fs::write(dir.path().join(".gitignore"), "").unwrap();
        let feed = feeds.feed(dir.path());
        feed.bump_policy_generation();
        publish(&feed, WorktreeEventKind::Modified, ".gitignore");
        eventually_resolves(&cache, dir.path(), "out").await;
    }

    /// Roots beyond the budget are evicted least recently used first, and
    /// an evicted root lets go of its subscription.
    #[tokio::test]
    async fn the_least_recently_used_root_is_evicted_with_its_subscription() {
        let dirs: Vec<TempDir> = (0..3).map(|_| TempDir::new().unwrap()).collect();
        for dir in &dirs {
            write(dir.path(), "note.md");
        }
        let feeds = Arc::new(Feeds::default());
        let cache = cache_with(
            &feeds,
            Limits {
                max_bytes: usize::MAX,
                max_roots: 2,
            },
        );
        cache.index(dirs[0].path()).await;
        cache.index(dirs[1].path()).await;
        cache.index(dirs[0].path()).await; // dirs[1] is now the oldest
        cache.index(dirs[2].path()).await;

        assert!(cache.cached(dirs[1].path()).is_none());
        assert!(cache.cached(dirs[0].path()).is_some());
        assert!(cache.cached(dirs[2].path()).is_some());
        let released = feeds.feed(dirs[1].path());
        tokio::time::timeout(secs(5), async {
            while released.subscriber_count() > 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("an evicted root drops its subscription");
    }

    #[tokio::test]
    async fn indexes_past_the_byte_budget_are_evicted() {
        let dirs: Vec<TempDir> = (0..2).map(|_| TempDir::new().unwrap()).collect();
        for dir in &dirs {
            write(dir.path(), "note.md");
        }
        let feeds = Arc::new(Feeds::default());
        let cache = cache_with(
            &feeds,
            Limits {
                max_bytes: 1,
                max_roots: usize::MAX,
            },
        );
        cache.index(dirs[0].path()).await;
        cache.index(dirs[1].path()).await;
        assert!(cache.cached(dirs[0].path()).is_none());
        assert!(cache.cached(dirs[1].path()).is_some(), "the newest is kept");
    }

    /// A root removed from disk is purged by its next build.
    #[tokio::test]
    async fn a_deleted_root_is_purged() {
        let parent = TempDir::new().unwrap();
        let root = parent.path().join("project");
        write(&root, "note.md");
        let feeds = Arc::new(Feeds::default());
        let cache = cache_with(&feeds, Limits::default());
        assert!(resolves(&cache, &root, "note").await);

        fs::remove_dir_all(&root).unwrap();
        let feed = feeds.feed(&root);
        publish(&feed, WorktreeEventKind::Deleted, "note.md");
        wait_until(&cache, || cache.cached(&root).is_none()).await;
        assert!(cache.index(&root).await.files().is_empty());
    }

    /// Many roots changing at once are all rebuilt: there is no queue to
    /// overflow.
    #[tokio::test]
    async fn every_dirty_root_is_rebuilt() {
        let dirs: Vec<TempDir> = (0..20).map(|_| TempDir::new().unwrap()).collect();
        let feeds = Arc::new(Feeds::default());
        let cache = cache_with(&feeds, Limits::default());
        for dir in &dirs {
            write(dir.path(), "note.md");
            cache.index(dir.path()).await;
        }
        for _ in 0..10 {
            for dir in &dirs {
                publish(
                    &feeds.feed(dir.path()),
                    WorktreeEventKind::Modified,
                    "note.md",
                );
            }
        }
        for dir in &dirs {
            write(dir.path(), "late.md");
            publish(
                &feeds.feed(dir.path()),
                WorktreeEventKind::Created,
                "late.md",
            );
        }
        for dir in &dirs {
            eventually_resolves(&cache, dir.path(), "late").await;
        }
    }

    /// A root whose watcher cannot start is still served, and revalidated
    /// on every read.
    #[tokio::test]
    async fn an_unwatched_root_revalidates_on_read() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "note.md");
        let feeds = Arc::new(Feeds::default());
        feeds.starting(dir.path()).set_readiness(Readiness::Failed);
        let cache = cache_with(&feeds, Limits::default());
        assert!(resolves(&cache, dir.path(), "note").await);
        write(dir.path(), "later.md");
        eventually_resolves(&cache, dir.path(), "later").await;
    }

    async fn warmed(cache: &FileSearchCache, dir: &TempDir) -> u64 {
        assert!(resolves(cache, dir.path(), "note").await);
        *cache.subscribe_updates().borrow()
    }

    #[tokio::test(start_paused = true)]
    async fn history_requests_coalesce_until_head_settles() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "note.md");
        let feeds = Arc::new(Feeds::default());
        let cache = cache_with(&feeds, Limits::default());
        let generation = warmed(&cache, &dir).await;
        let names = cache.name_versions();
        let mut updates = cache.subscribe_updates();
        updates.borrow_and_update();

        for _ in 0..5 {
            cache.shared.note_history(dir.path());
            tokio::time::sleep(secs(2)).await;
        }
        let last_request = Instant::now() - secs(2);
        assert_eq!(*updates.borrow(), generation, "no build during the burst");

        updates.changed().await.unwrap();
        assert_eq!(*updates.borrow_and_update(), generation + 1, "one build");
        assert_eq!(cache.name_versions(), names, "history preserves names");
        let waited = Instant::now() - last_request;
        assert!(
            waited >= HISTORY_QUIET_PERIOD && waited < HISTORY_QUIET_PERIOD + secs(1),
            "built {waited:?} after the last request"
        );

        tokio::time::sleep(HISTORY_MAX_DELAY * 2).await;
        assert_eq!(*updates.borrow(), generation + 1, "nothing left queued");
    }

    #[tokio::test(start_paused = true)]
    async fn steady_history_requests_build_at_most_once_per_cap() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "note.md");
        let feeds = Arc::new(Feeds::default());
        let cache = Arc::new(cache_with(&feeds, Limits::default()));
        let generation = warmed(&cache, &dir).await;
        let mut updates = cache.subscribe_updates();
        updates.borrow_and_update();

        let started = Instant::now();
        let requester = tokio::spawn({
            let cache = cache.clone();
            let repo = dir.path().to_path_buf();
            async move {
                loop {
                    cache.shared.note_history(&repo);
                    tokio::time::sleep(secs(5)).await;
                }
            }
        });

        updates.changed().await.unwrap();
        let first = Instant::now() - started;
        assert!(
            first >= HISTORY_MAX_DELAY && first < HISTORY_MAX_DELAY + secs(1),
            "first build after {first:?}"
        );
        assert_eq!(*updates.borrow_and_update(), generation + 1);

        tokio::time::sleep(HISTORY_MAX_DELAY - secs(6)).await;
        assert_eq!(
            *updates.borrow(),
            generation + 1,
            "no second build within the cap"
        );
        requester.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn walks_run_immediately_while_history_is_deferred() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "note.md");
        let feeds = Arc::new(Feeds::default());
        let cache = cache_with(&feeds, Limits::default());
        let generation = warmed(&cache, &dir).await;
        let mut updates = cache.subscribe_updates();
        updates.borrow_and_update();

        cache.shared.note_history(dir.path());
        let requested = Instant::now();
        write(dir.path(), "other.md");
        publish(
            &feeds.feed(dir.path()),
            WorktreeEventKind::Created,
            "other.md",
        );
        updates.changed().await.unwrap();
        assert!(Instant::now() - requested < secs(1));
        assert!(resolves(&cache, dir.path(), "other").await);

        updates.borrow_and_update();
        updates.changed().await.unwrap();
        assert_eq!(
            *updates.borrow(),
            generation + 2,
            "the deferred history build still runs after its quiet period"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn history_for_an_unsearched_root_builds_nothing() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "note.md");
        let feeds = Arc::new(Feeds::default());
        let cache = cache_with(&feeds, Limits::default());
        let updates = cache.subscribe_updates();

        cache.shared.note_history(dir.path());
        tokio::time::sleep(HISTORY_MAX_DELAY * 2).await;

        assert_eq!(*updates.borrow(), 0);
        assert!(cache.cached(dir.path()).is_none());
    }
}
