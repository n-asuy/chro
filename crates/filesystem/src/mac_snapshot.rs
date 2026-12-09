//! Native macOS notifications drive incremental, filtered snapshots.
//!
//! FSEvents names the paths that changed. Only those subtrees are rescanned
//! and diffed against the previous snapshot, so the cost of a change is
//! proportional to what changed, not to the size of the watched root. A full
//! rescan happens only when the kernel reports dropped events. An idle root
//! performs no walks.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::Metadata,
    io,
    ops::Bound,
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Condvar, Mutex},
    thread,
    time::{Duration, SystemTime},
};

use notify::{Event, EventKind, FsEventWatcher, RecursiveMode, Watcher};

// Shared by worktree and git-metadata watchers, including their initial scans.
// A burst across roots must not saturate the filesystem or blocking pool.
const SCAN_CONCURRENCY: usize = 2;
static SCANS: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());
/// Delay before a scope whose scan failed is read again.
const RETRY_DELAY: Duration = Duration::from_secs(1);

struct ScanPermit;
impl ScanPermit {
    fn acquire() -> Self {
        let (active, ready) = &SCANS;
        let mut active = active.lock().unwrap();
        while *active == SCAN_CONCURRENCY {
            active = ready.wait(active).unwrap();
        }
        *active += 1;
        Self
    }
}
impl Drop for ScanPermit {
    fn drop(&mut self) {
        let (active, ready) = &SCANS;
        *active.lock().unwrap() -= 1;
        ready.notify_one();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Fingerprint {
    is_dir: bool,
    len: u64,
    modified: Option<SystemTime>,
}
impl Fingerprint {
    pub(crate) fn from_metadata(metadata: &Metadata) -> Self {
        Self {
            is_dir: metadata.is_dir(),
            len: metadata.len(),
            modified: metadata.modified().ok(),
        }
    }
    pub(crate) fn is_dir(self) -> bool {
        self.is_dir
    }
}

/// Ordered by path components, so a directory's descendants are contiguous
/// and directly follow it. Subtree diffs rely on this.
pub(crate) type Snapshot = BTreeMap<PathBuf, Fingerprint>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ChangeKind {
    Created,
    Modified,
    Deleted,
}

/// Entries of `map` at `scope` and below it, in order.
pub(crate) fn subtree<'a, V>(
    map: &'a BTreeMap<PathBuf, V>,
    scope: &'a Path,
) -> impl Iterator<Item = (&'a PathBuf, &'a V)> {
    map.range::<Path, _>((Bound::Included(scope), Bound::Unbounded))
        .take_while(move |(path, _)| path.starts_with(scope))
}

/// What a watched root contains, read one subtree at a time.
pub(crate) trait SnapshotSource: Send + 'static {
    /// Entries at `scope` and below it, excluding the watched root itself.
    /// A scope that is missing, unreadable or filtered out yields an empty
    /// snapshot. An error means the scope could not be read and the previous
    /// state must be kept.
    fn scan(&mut self, scope: &Path) -> io::Result<Snapshot>;

    /// The subtree a change at `path` can affect. A source whose filtering
    /// rules live in files widens the scope when such a file changes.
    fn scope(&mut self, path: &Path) -> PathBuf {
        path.to_path_buf()
    }
}

/// Paths waiting for the worker. A full rescan subsumes every path.
#[derive(Default)]
struct Pending {
    full: bool,
    paths: BTreeSet<PathBuf>,
}

/// Collects changed paths while a scan runs and wakes the worker. Keeping
/// paths that arrive during a scan is essential: a file can change after the
/// scanner visited it but before the pass finishes.
#[derive(Clone)]
struct ScanRequests {
    pending: Arc<Mutex<Pending>>,
    wake: mpsc::SyncSender<()>,
}
impl ScanRequests {
    fn request_paths(&self, paths: impl IntoIterator<Item = PathBuf>) {
        let mut pending = self.pending.lock().unwrap();
        let before = pending.paths.len();
        pending.paths.extend(paths);
        if pending.paths.len() != before {
            drop(pending);
            self.wake();
        }
    }
    fn request_full(&self) {
        self.pending.lock().unwrap().full = true;
        self.wake();
    }
    fn wake(&self) {
        let _ = self.wake.try_send(());
    }
    fn take(&self) -> Pending {
        std::mem::take(&mut *self.pending.lock().unwrap())
    }
}

pub(crate) struct FilteredSnapshotWatcher {
    native: Option<FsEventWatcher>,
    requests: ScanRequests,
    stopped: Arc<std::sync::atomic::AtomicBool>,
    task: Option<thread::JoinHandle<()>>,
}
impl FilteredSnapshotWatcher {
    /// `relevant` runs on the native callback thread and must stay cheap: it
    /// only drops paths that can never change the snapshot.
    pub(crate) fn new<Source, Notify, Relevant>(
        root: &Path,
        relevant: Relevant,
        mut source: Source,
        mut notify: Notify,
    ) -> notify::Result<Self>
    where
        Source: SnapshotSource,
        Notify: FnMut(ChangeKind, PathBuf, Fingerprint) + Send + 'static,
        Relevant: Fn(&Path) -> bool + Send + 'static,
    {
        use std::sync::atomic::{AtomicBool, Ordering};

        let root = root.to_path_buf();
        let (wake, receiver) = mpsc::sync_channel(1);
        let requests = ScanRequests {
            pending: Arc::default(),
            wake,
        };
        let stopped = Arc::new(AtomicBool::new(false));
        let callback_requests = requests.clone();
        let mut native = FsEventWatcher::new(
            move |event: notify::Result<Event>| match event {
                // A dropped native batch requests a complete reconciliation,
                // even if its path would normally be filtered out.
                Ok(event) if event.need_rescan() => callback_requests.request_full(),
                Ok(event) if matches!(event.kind, EventKind::Access(_)) => {}
                Ok(event) => callback_requests
                    .request_paths(event.paths.into_iter().filter(|path| relevant(path))),
                Err(_) => callback_requests.request_full(),
            },
            notify::Config::default(),
        )?;
        // Register before taking the snapshot so changes during setup are
        // retained as pending paths.
        native.watch(&root, RecursiveMode::Recursive)?;
        let mut previous = {
            let _permit = ScanPermit::acquire();
            source.scan(&root).map_err(notify::Error::io)?
        };
        let worker_requests = requests.clone();
        let worker_stopped = stopped.clone();
        let task = thread::Builder::new()
            .name("chro filesystem snapshots".into())
            .spawn(move || {
                let mut failed: Vec<PathBuf> = Vec::new();
                loop {
                    let received = if failed.is_empty() {
                        receiver
                            .recv()
                            .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
                    } else {
                        receiver.recv_timeout(RETRY_DELAY)
                    };
                    if matches!(received, Err(mpsc::RecvTimeoutError::Disconnected))
                        || worker_stopped.load(Ordering::Acquire)
                    {
                        return;
                    }
                    let _permit = ScanPermit::acquire();
                    if worker_stopped.load(Ordering::Acquire) {
                        return;
                    }
                    // Take everything queued before this pass. Paths arriving
                    // during the pass remain for the next one.
                    let mut pending = worker_requests.take();
                    pending.paths.extend(failed.drain(..));
                    for scope in scopes(&root, pending, &mut source) {
                        match source.scan(&scope) {
                            Ok(current) => {
                                apply_subtree(&mut previous, &scope, current, &mut notify)
                            }
                            Err(error) => {
                                // Never turn a failed read into mass deletions.
                                tracing::warn!(
                                    scope = %scope.display(),
                                    "filesystem snapshot failed; retaining previous state: {error}"
                                );
                                failed.push(scope);
                            }
                        }
                    }
                }
            })
            .map_err(notify::Error::io)?;
        Ok(Self {
            native: Some(native),
            requests,
            stopped,
            task: Some(task),
        })
    }
}
impl Drop for FilteredSnapshotWatcher {
    fn drop(&mut self) {
        self.stopped
            .store(true, std::sync::atomic::Ordering::Release);
        drop(self.native.take());
        self.requests.wake();
        if let Some(task) = self.task.take() {
            let _ = task.join();
        }
    }
}

/// The minimal set of subtrees covering every pending path. Paths outside the
/// root are dropped, and so is the root itself: an event naming it reports its
/// own attributes, which are not in the snapshot, while changes below it name
/// their own paths. A path inside another pending subtree is redundant.
fn scopes(root: &Path, pending: Pending, source: &mut impl SnapshotSource) -> Vec<PathBuf> {
    if pending.full {
        return vec![root.to_path_buf()];
    }
    let widened: BTreeSet<PathBuf> = pending
        .paths
        .iter()
        .filter(|path| path.starts_with(root) && path.as_path() != root)
        .map(|path| source.scope(path))
        .collect();
    let mut scopes: Vec<PathBuf> = Vec::new();
    for scope in widened {
        if scopes.last().is_some_and(|last| scope.starts_with(last)) {
            continue;
        }
        scopes.push(scope);
    }
    scopes
}

/// Replace the part of `previous` at and below `scope` with `current`,
/// reporting every difference.
fn apply_subtree(
    previous: &mut Snapshot,
    scope: &Path,
    current: Snapshot,
    notify: &mut impl FnMut(ChangeKind, PathBuf, Fingerprint),
) {
    let stale: Vec<(PathBuf, Fingerprint)> = subtree(previous, scope)
        .filter(|(path, _)| !current.contains_key(*path))
        .map(|(path, fingerprint)| (path.clone(), *fingerprint))
        .collect();
    for (path, fingerprint) in stale {
        previous.remove(&path);
        notify(ChangeKind::Deleted, path, fingerprint);
    }
    for (path, fingerprint) in current {
        match previous.insert(path.clone(), fingerprint) {
            None => notify(ChangeKind::Created, path, fingerprint),
            Some(old) if old != fingerprint => notify(ChangeKind::Modified, path, fingerprint),
            Some(_) => {}
        }
    }
}

#[cfg(test)]
mod scheduling_tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    const WAIT: Duration = Duration::from_secs(10);

    fn file(len: u64) -> Fingerprint {
        Fingerprint {
            is_dir: false,
            len,
            modified: None,
        }
    }

    /// Serves a fixed in-memory tree and reports every scope it is asked for.
    struct FakeSource {
        tree: Arc<Mutex<Snapshot>>,
        scanned: mpsc::Sender<PathBuf>,
        gate: Option<(usize, mpsc::Receiver<()>)>,
        fail: Arc<Mutex<BTreeSet<PathBuf>>>,
        passes: usize,
    }
    impl FakeSource {
        fn new(tree: Arc<Mutex<Snapshot>>) -> (Self, mpsc::Receiver<PathBuf>) {
            let (scanned, scans) = mpsc::channel();
            let source = Self {
                tree,
                scanned,
                gate: None,
                fail: Arc::default(),
                passes: 0,
            };
            (source, scans)
        }
    }
    impl SnapshotSource for FakeSource {
        fn scan(&mut self, scope: &Path) -> io::Result<Snapshot> {
            self.passes += 1;
            let tree = self.tree.lock().unwrap().clone();
            self.scanned.send(scope.to_path_buf()).unwrap();
            if let Some((pass, gate)) = &self.gate {
                if *pass == self.passes {
                    gate.recv_timeout(WAIT).unwrap();
                }
            }
            if self.fail.lock().unwrap().contains(scope) {
                return Err(io::Error::other("unreadable"));
            }
            Ok(subtree(&tree, scope)
                .map(|(path, fingerprint)| (path.clone(), *fingerprint))
                .collect())
        }
    }

    fn tempdir_root() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        (dir, root)
    }

    #[test]
    fn an_idle_watcher_does_not_repeat_its_initial_snapshot() {
        let (_dir, root) = tempdir_root();
        let (source, scans) = FakeSource::new(Arc::default());
        // Native events for the freshly created directory are not idleness.
        let watcher = FilteredSnapshotWatcher::new(&root, |_| false, source, |_, _, _| {}).unwrap();
        assert_eq!(scans.recv_timeout(WAIT).unwrap(), root);
        let idle_scan = scans.recv_timeout(Duration::from_millis(600));
        drop(watcher);
        assert!(
            idle_scan.is_err(),
            "an idle repository must wait for a filesystem notification"
        );
    }

    #[test]
    fn a_native_change_rescans_only_the_changed_path() {
        let (_dir, root) = tempdir_root();
        let (source, scans) = FakeSource::new(Arc::default());
        let watcher = FilteredSnapshotWatcher::new(&root, |_| true, source, |_, _, _| {}).unwrap();
        assert_eq!(scans.recv_timeout(WAIT).unwrap(), root);
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
        let scope = scans.recv_timeout(WAIT).unwrap();
        drop(watcher);
        assert_ne!(
            scope, root,
            "a single change must not rescan the whole root"
        );
        assert!(
            scope.starts_with(root.join("src")),
            "unexpected scope {scope:?}"
        );
    }

    #[test]
    fn nested_and_foreign_paths_collapse_into_the_covering_scopes() {
        let root = PathBuf::from("/root");
        let (mut source, _scans) = FakeSource::new(Arc::default());
        let pending = Pending {
            full: false,
            paths: [
                "/root/a/b/c.txt",
                "/root/a",
                "/root/a.txt",
                "/root/z/y",
                "/root",
                "/elsewhere/x",
            ]
            .into_iter()
            .map(PathBuf::from)
            .collect(),
        };
        assert_eq!(
            scopes(&root, pending, &mut source),
            ["/root/a", "/root/a.txt", "/root/z/y"].map(PathBuf::from)
        );
        let full = Pending {
            full: true,
            paths: [PathBuf::from("/root/a")].into(),
        };
        assert_eq!(scopes(&root, full, &mut source), [root]);
    }

    #[test]
    fn a_subtree_diff_reports_changes_and_leaves_siblings_alone() {
        let mut previous = Snapshot::from([
            (PathBuf::from("/r/a"), file(0)),
            (PathBuf::from("/r/a/gone"), file(1)),
            (PathBuf::from("/r/a/kept"), file(1)),
            (PathBuf::from("/r/a/edited"), file(1)),
            (PathBuf::from("/r/a.txt"), file(1)),
            (PathBuf::from("/r/ab"), file(1)),
        ]);
        let current = Snapshot::from([
            (PathBuf::from("/r/a"), file(0)),
            (PathBuf::from("/r/a/kept"), file(1)),
            (PathBuf::from("/r/a/edited"), file(2)),
            (PathBuf::from("/r/a/new"), file(1)),
        ]);
        let mut changes = Vec::new();
        apply_subtree(
            &mut previous,
            Path::new("/r/a"),
            current,
            &mut |kind, path, _| changes.push((kind, path)),
        );
        changes.sort();
        assert_eq!(
            changes,
            [
                (ChangeKind::Created, PathBuf::from("/r/a/new")),
                (ChangeKind::Modified, PathBuf::from("/r/a/edited")),
                (ChangeKind::Deleted, PathBuf::from("/r/a/gone")),
            ]
        );
        assert!(previous.contains_key(Path::new("/r/a.txt")));
        assert!(previous.contains_key(Path::new("/r/ab")));
        assert!(!previous.contains_key(Path::new("/r/a/gone")));
    }

    #[test]
    fn paths_arriving_during_a_scan_are_kept_for_the_next_pass() {
        let (_dir, root) = tempdir_root();
        let note = root.join("note.md");
        let tree = Arc::new(Mutex::new(Snapshot::from([(note.clone(), file(1))])));
        let (mut source, scans) = FakeSource::new(tree.clone());
        let (release, blocked) = mpsc::channel();
        source.gate = Some((2, blocked));
        let (changed, changes) = mpsc::channel();
        let watcher = FilteredSnapshotWatcher::new(
            &root,
            |_| false, // Exercise scheduling independently of native batching.
            source,
            move |kind, _, fingerprint| changed.send((kind, fingerprint.len)).unwrap(),
        )
        .unwrap();
        assert_eq!(scans.recv_timeout(WAIT).unwrap(), root);
        watcher.requests.request_paths([note.clone()]);
        assert_eq!(scans.recv_timeout(WAIT).unwrap(), note);
        // Pass 2 has already read the old value. The trailing request must
        // survive the running pass, regardless of the size of the burst.
        tree.lock().unwrap().insert(note.clone(), file(2));
        for _ in 0..10_000 {
            watcher.requests.request_paths([note.clone()]);
        }
        release.send(()).unwrap();
        assert_eq!(scans.recv_timeout(WAIT).unwrap(), note);
        assert_eq!(
            changes.recv_timeout(WAIT).unwrap(),
            (ChangeKind::Modified, 2)
        );
        assert!(scans.recv_timeout(Duration::from_millis(300)).is_err());
    }

    #[test]
    fn a_failed_scope_keeps_its_entries_and_is_retried_alone() {
        let (_dir, root) = tempdir_root();
        let note = root.join("note.md");
        let tree = Arc::new(Mutex::new(Snapshot::from([(note.clone(), file(1))])));
        let (source, scans) = FakeSource::new(tree.clone());
        let fail = source.fail.clone();
        let deletions = Arc::new(AtomicU64::new(0));
        let counted = deletions.clone();
        let watcher = FilteredSnapshotWatcher::new(
            &root,
            |_| false,
            source,
            move |kind, _, _| {
                if kind == ChangeKind::Deleted {
                    counted.fetch_add(1, Ordering::Relaxed);
                }
            },
        )
        .unwrap();
        assert_eq!(scans.recv_timeout(WAIT).unwrap(), root);
        fail.lock().unwrap().insert(note.clone());
        watcher.requests.request_paths([note.clone()]);
        assert_eq!(scans.recv_timeout(WAIT).unwrap(), note);
        // Retried without any further notification, and only that scope.
        assert_eq!(scans.recv_timeout(WAIT).unwrap(), note);
        fail.lock().unwrap().clear();
        assert_eq!(scans.recv_timeout(WAIT).unwrap(), note);
        assert!(scans.recv_timeout(Duration::from_millis(1500)).is_err());
        drop(watcher);
        assert_eq!(deletions.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn snapshot_admission_is_bounded_across_roots() {
        let (entered, entries) = mpsc::channel();
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let mut workers = Vec::new();
        for _ in 0..8 {
            let entered = entered.clone();
            let release = release.clone();
            workers.push(thread::spawn(move || {
                let _permit = ScanPermit::acquire();
                entered.send(()).unwrap();
                let (done, ready) = &*release;
                let mut done = done.lock().unwrap();
                while !*done {
                    done = ready.wait(done).unwrap();
                }
            }));
        }
        for _ in 0..SCAN_CONCURRENCY {
            entries.recv_timeout(WAIT).unwrap();
        }
        let extra = entries.recv_timeout(Duration::from_millis(200));
        *release.0.lock().unwrap() = true;
        release.1.notify_all();
        for worker in workers {
            worker.join().unwrap();
        }
        assert!(
            extra.is_err(),
            "more than two root snapshots ran concurrently"
        );
    }
}
