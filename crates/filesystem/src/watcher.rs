//! Shared, per-worktree filesystem watcher.
//!
//! A single recursive watcher is created per canonical worktree root and shared
//! by every consumer (the workspace tree and each diff stream). This collapses
//! what used to be one recursive watcher per subscription into one per worktree.
//!
//! Native recursive watchers cannot exclude subtrees at registration time, so ignored paths
//! (`.git`, `node_modules`, `target`, and anything gitignored) are dropped at the
//! earliest possible point: inside the watcher callback, before events ever reach
//! the debounce buffer. Surviving events are coalesced by path over a short window
//! and broadcast as batches, so heavy build/dependency churn no longer drives CPU.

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
use ignore::gitignore::{Gitignore, GitignoreBuilder};
#[cfg(not(target_os = "macos"))]
use ignore::WalkBuilder;
#[cfg(not(target_os = "macos"))]
use notify::{
    Config as NotifyConfig, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
};
use thiserror::Error;
use tokio::{
    sync::{broadcast, mpsc},
    task::JoinHandle,
    time::MissedTickBehavior,
};

/// Window over which raw events are coalesced before broadcasting a batch.
const DEBOUNCE_WINDOW: Duration = Duration::from_millis(200);
/// How often an idle watcher checks whether it still has subscribers.
const IDLE_POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Broadcast backlog. Each item is a coalesced batch, so this is generous.
const EVENT_CHANNEL_CAPACITY: usize = 256;
/// Raw notify callbacks can outpace an async consumer during a build storm.
/// Bounding this queue keeps that storm from becoming an unbounded heap.
const INGEST_CHANNEL_CAPACITY: usize = 8192;
/// Directories whose churn is never relevant and is dropped before debouncing.
/// `.git` is git's own metadata (never in `.gitignore`); the others are the
/// usual heavy build/dependency trees and act as a fast guard even when a repo
/// forgets to gitignore them.
const HARD_IGNORED_DIRS: [&str; 3] = [".git", "node_modules", "target"];

#[derive(Debug, Error)]
pub enum FilesystemWatcherError {
    #[error(transparent)]
    Notify(#[from] notify::Error),
    #[error(transparent)]
    Ignore(#[from] ignore::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("Failed to build gitignore: {0}")]
    GitignoreBuilder(String),
}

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
    pub relative_path: String,
    pub is_dir: bool,
}

/// A batch of coalesced events emitted on one debounce tick. Shared via `Arc`
/// so broadcasting to many subscribers stays cheap.
pub type WorktreeEventBatch = Arc<Vec<WorktreeEvent>>;

struct WatcherEntry {
    sender: broadcast::Sender<WorktreeEventBatch>,
    task: JoinHandle<()>,
    id: u64,
}

/// Owns one recursive watcher per canonical worktree root and hands out
/// broadcast subscriptions. Cloning shares the same underlying registry.
#[derive(Clone, Default)]
pub struct WorktreeWatcherService {
    watchers: Arc<Mutex<HashMap<PathBuf, WatcherEntry>>>,
    next_id: Arc<AtomicU64>,
}

impl WorktreeWatcherService {
    /// Subscribe to change events for `worktree_path`. Reuses an existing
    /// watcher for the same canonical path; otherwise spins one up. Returns
    /// immediately; the (blocking) gitignore scan and watcher registration run
    /// off-thread, so a brand-new subscriber may miss events for a few hundred
    /// milliseconds during setup.
    pub fn subscribe(&self, worktree_path: PathBuf) -> broadcast::Receiver<WorktreeEventBatch> {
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
            return entry.sender.subscribe();
        }

        let (sender, receiver) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let task = self.spawn_watcher(canonical_root.clone(), id, sender.clone());
        watchers.insert(canonical_root, WatcherEntry { sender, task, id });
        receiver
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

    fn spawn_watcher(
        &self,
        canonical_root: PathBuf,
        id: u64,
        sender: broadcast::Sender<WorktreeEventBatch>,
    ) -> JoinHandle<()> {
        let this = self.clone();

        tokio::spawn(async move {
            let (ingest_tx, mut ingest_rx) =
                mpsc::channel::<(WorktreeEventKind, String, bool)>(INGEST_CHANNEL_CAPACITY);
            let overflowed = Arc::new(AtomicBool::new(false));

            let build_root = canonical_root.clone();
            let callback_overflowed = overflowed.clone();
            let watcher = match tokio::task::spawn_blocking(move || {
                build_watcher(&build_root, ingest_tx, callback_overflowed)
            })
            .await
            {
                Ok(Ok(watcher)) => watcher,
                Ok(Err(err)) => {
                    tracing::error!(
                        root = %canonical_root.display(),
                        "failed to build worktree watcher: {err}"
                    );
                    this.remove_if_matching(&canonical_root, id);
                    return;
                }
                Err(join_err) => {
                    tracing::error!("worktree watcher build join error: {join_err}");
                    this.remove_if_matching(&canonical_root, id);
                    return;
                }
            };
            // Keep the watcher alive for as long as this task runs.
            let _watcher = watcher;

            let mut pending: HashMap<String, (WorktreeEventKind, bool)> = HashMap::new();
            let mut flush = tokio::time::interval(DEBOUNCE_WINDOW);
            flush.set_missed_tick_behavior(MissedTickBehavior::Skip);
            let mut idle = tokio::time::interval(IDLE_POLL_INTERVAL);
            idle.set_missed_tick_behavior(MissedTickBehavior::Skip);

            loop {
                tokio::select! {
                    received = ingest_rx.recv() => {
                        match received {
                            Some((kind, relative_path, is_dir)) => {
                                // Last write wins within the window.
                                pending.insert(relative_path, (kind, is_dir));
                            }
                            None => break,
                        }
                    }
                    _ = flush.tick() => {
                        let did_overflow = overflowed.swap(false, Ordering::AcqRel);
                        if pending.is_empty() && !did_overflow {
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
                        if did_overflow {
                            // Empty path is an internal resync marker. Consumers
                            // that maintain derived state perform a full refresh.
                            batch.push(WorktreeEvent {
                                kind: WorktreeEventKind::Modified,
                                relative_path: String::new(),
                                is_dir: true,
                            });
                        }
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

            this.remove_if_matching(&canonical_root, id);
        })
    }

    #[cfg(test)]
    fn watcher_count(&self) -> usize {
        self.watchers.lock().unwrap().len()
    }
}

/// Build a recursive watcher whose callback filters ignored paths before they
/// reach the debounce buffer, forwarding survivors on `ingest_tx`.
#[cfg(not(target_os = "macos"))]
fn build_watcher(
    canonical_root: &Path,
    ingest_tx: mpsc::Sender<(WorktreeEventKind, String, bool)>,
    overflowed: Arc<AtomicBool>,
) -> Result<RecommendedWatcher, FilesystemWatcherError> {
    let gitignore = build_gitignore_set(canonical_root)?;
    let root = canonical_root.to_path_buf();

    let mut watcher = RecommendedWatcher::new(
        move |result: Result<Event, notify::Error>| {
            let Ok(event) = result else {
                return;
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
                if relative.as_os_str().is_empty() || is_ignored(relative, &gitignore) {
                    continue;
                }
                let relative_path = relative.to_string_lossy().replace('\\', "/");
                let is_dir = absolute_path.is_dir();
                // Channel only closes once this watcher is dropped; ignore errors.
                if matches!(
                    ingest_tx.try_send((kind, relative_path, is_dir)),
                    Err(mpsc::error::TrySendError::Full(_))
                ) {
                    overflowed.store(true, Ordering::Release);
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
    overflowed: Arc<AtomicBool>,
) -> Result<crate::mac_snapshot::FilteredSnapshotWatcher, FilesystemWatcherError> {
    use crate::mac_snapshot::{ChangeKind, FilteredSnapshotWatcher};

    let root = canonical_root.to_path_buf();
    let hint_root = root.clone();
    Ok(FilteredSnapshotWatcher::new(
        canonical_root,
        move |path| workspace_hint_matters(&hint_root, path),
        workspace_source::WorkspaceSource::new(root.clone()),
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
                overflowed.store(true, Ordering::Release);
            }
        },
    )?)
}

/// Runs on the native callback thread, so it only drops what can never be in
/// the snapshot: hard-ignored trees. Gitignore rules are applied by the
/// source, which caches them per directory.
#[cfg(target_os = "macos")]
fn workspace_hint_matters(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    relative == Path::new(workspace_source::INFO_EXCLUDE)
        || !relative.components().any(|component| {
            component
                .as_os_str()
                .to_str()
                .is_some_and(|name| HARD_IGNORED_DIRS.contains(&name))
        })
}

#[cfg(target_os = "macos")]
mod workspace_source {
    //! The worktree as the tree, editors and search index see it: everything
    //! except hard-ignored trees and paths excluded by the workspace's own
    //! `.gitignore` files (at any depth) and `.git/info/exclude`. User-global
    //! ignore files and `.ignore` must not hide source files.

    use std::{
        collections::BTreeMap,
        fs, io,
        path::{Component, Path, PathBuf},
        sync::Arc,
    };

    use ignore::gitignore::{Gitignore, GitignoreBuilder};

    use super::HARD_IGNORED_DIRS;
    use crate::mac_snapshot::{subtree, Fingerprint, Snapshot, SnapshotSource};

    pub(super) const INFO_EXCLUDE: &str = ".git/info/exclude";

    pub(crate) struct WorkspaceSource {
        root: PathBuf,
        /// Compiled rules per directory, empty where a directory has none.
        rules: BTreeMap<PathBuf, Arc<Gitignore>>,
    }

    impl WorkspaceSource {
        pub(crate) fn new(root: PathBuf) -> Self {
            Self {
                root,
                rules: BTreeMap::new(),
            }
        }

        fn rules_in(&mut self, dir: &Path) -> Arc<Gitignore> {
            if let Some(rules) = self.rules.get(dir) {
                return rules.clone();
            }
            let mut builder = GitignoreBuilder::new(dir);
            let mut files = vec![dir.join(".gitignore")];
            if dir == self.root {
                files.push(dir.join(INFO_EXCLUDE));
            }
            for file in files {
                if file.is_file() {
                    builder.add(file);
                }
            }
            let rules = Arc::new(builder.build().unwrap_or_else(|error| {
                tracing::warn!(dir = %dir.display(), "invalid ignore rules: {error}");
                Gitignore::empty()
            }));
            self.rules.insert(dir.to_path_buf(), rules.clone());
            rules
        }

        fn walk(
            &mut self,
            dir: &Path,
            chain: &mut Vec<Arc<Gitignore>>,
            snapshot: &mut Snapshot,
        ) -> io::Result<()> {
            let entries = match fs::read_dir(dir) {
                Ok(entries) => entries,
                Err(error) if is_absent(&error) => return Ok(()),
                Err(error) => return Err(error),
            };
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) if is_absent(&error) => continue,
                    Err(error) => return Err(error),
                };
                if is_hard_ignored(&entry.file_name()) {
                    continue;
                }
                // Does not follow symlinks.
                let metadata = match entry.metadata() {
                    Ok(metadata) => metadata,
                    Err(error) if is_absent(&error) => continue,
                    Err(error) => return Err(error),
                };
                let path = entry.path();
                if chain_ignores(chain, &path, metadata.is_dir()) {
                    continue;
                }
                snapshot.insert(path.clone(), Fingerprint::from_metadata(&metadata));
                if metadata.is_dir() {
                    chain.push(self.rules_in(&path));
                    let walked = self.walk(&path, chain, snapshot);
                    chain.pop();
                    walked?;
                }
            }
            Ok(())
        }
    }

    impl SnapshotSource for WorkspaceSource {
        fn scan(&mut self, scope: &Path) -> io::Result<Snapshot> {
            let mut snapshot = Snapshot::new();
            let Ok(relative) = scope.strip_prefix(&self.root) else {
                return Ok(snapshot);
            };
            let root = self.root.clone();
            let mut chain = vec![self.rules_in(&root)];
            let mut path = root;
            let mut components = relative.components().peekable();
            while let Some(component) = components.next() {
                let Component::Normal(name) = component else {
                    return Ok(snapshot);
                };
                if is_hard_ignored(name) {
                    return Ok(snapshot);
                }
                path.push(name);
                let is_last = components.peek().is_none();
                // Ancestors of an existing scope are directories.
                let metadata = if is_last {
                    match fs::symlink_metadata(&path) {
                        Ok(metadata) => Some(metadata),
                        Err(error) if is_absent(&error) => return Ok(snapshot),
                        Err(error) => return Err(error),
                    }
                } else {
                    None
                };
                let is_dir = metadata.as_ref().is_none_or(|metadata| metadata.is_dir());
                if chain_ignores(&chain, &path, is_dir) {
                    return Ok(snapshot);
                }
                if let Some(metadata) = metadata {
                    snapshot.insert(path.clone(), Fingerprint::from_metadata(&metadata));
                }
                if is_dir {
                    chain.push(self.rules_in(&path));
                }
            }
            if path == self.root || snapshot.get(&path).is_some_and(|entry| entry.is_dir()) {
                self.walk(&path, &mut chain, &mut snapshot)?;
            }
            Ok(snapshot)
        }

        fn scope(&mut self, path: &Path) -> PathBuf {
            // A replaced directory may bring different rules.
            let stale: Vec<PathBuf> = subtree(&self.rules, path)
                .map(|(dir, _)| dir.clone())
                .collect();
            for dir in stale {
                self.rules.remove(&dir);
            }
            let owner = if path.file_name().is_some_and(|name| name == ".gitignore") {
                path.parent()
            } else if path.strip_prefix(&self.root).ok() == Some(Path::new(INFO_EXCLUDE)) {
                Some(self.root.as_path())
            } else {
                None
            };
            match owner {
                Some(dir) => {
                    let dir = dir.to_path_buf();
                    self.rules.remove(&dir);
                    dir
                }
                None => path.to_path_buf(),
            }
        }
    }

    /// Deeper rules take precedence, as in git. The walk never descends into
    /// an ignored directory, so only the entry itself is matched.
    fn chain_ignores(chain: &[Arc<Gitignore>], path: &Path, is_dir: bool) -> bool {
        for rules in chain.iter().rev() {
            let matched = rules.matched(path, is_dir);
            if matched.is_ignore() {
                return true;
            }
            if matched.is_whitelist() {
                return false;
            }
        }
        false
    }

    fn is_hard_ignored(name: &std::ffi::OsStr) -> bool {
        name.to_str()
            .is_some_and(|name| HARD_IGNORED_DIRS.contains(&name))
    }

    /// Entries that vanished or cannot be read are outside the snapshot. They
    /// are not failures: one protected directory must not stall the root.
    fn is_absent(error: &io::Error) -> bool {
        matches!(
            error.kind(),
            io::ErrorKind::NotFound
                | io::ErrorKind::PermissionDenied
                | io::ErrorKind::NotADirectory
        )
    }
}

fn canonicalize_lossy(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Collect every `.gitignore` reachable under `root` (skipping ignored dirs) into
/// a single matcher, plus the repo's `.git/info/exclude`.
#[cfg(not(target_os = "macos"))]
fn build_gitignore_set(root: &Path) -> Result<Gitignore, FilesystemWatcherError> {
    let mut builder = GitignoreBuilder::new(root);

    WalkBuilder::new(root)
        .follow_links(false)
        .hidden(false)
        .filter_entry(|entry| {
            entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false)
                || entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name == ".gitignore")
        })
        .build()
        .try_for_each(|result| match result {
            Ok(dir_entry) => {
                if !dir_entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false) {
                    builder.add(dir_entry.path());
                }
                Ok(())
            }
            Err(err)
                if err.io_error().is_some_and(|io_err| {
                    io_err.kind() == std::io::ErrorKind::PermissionDenied
                }) =>
            {
                tracing::warn!("Permission denied reading path: {}", err);
                Ok(())
            }
            Err(e) => Err(FilesystemWatcherError::Ignore(e)),
        })?;

    let info_exclude = root.join(".git/info/exclude");
    if info_exclude.exists() {
        builder.add(info_exclude);
    }

    builder
        .build()
        .map_err(|err| FilesystemWatcherError::GitignoreBuilder(err.to_string()))
}

/// Whether `relative` (relative to the worktree root) should be dropped.
#[cfg(not(target_os = "macos"))]
fn is_ignored(relative: &Path, gitignore: &Gitignore) -> bool {
    for component in relative.components() {
        if let std::path::Component::Normal(name) = component {
            if name
                .to_str()
                .is_some_and(|n| HARD_IGNORED_DIRS.contains(&n))
            {
                return true;
            }
        }
    }

    // Directory-ness is unknown without a stat; the extension heuristic matches
    // the previous behaviour and avoids a syscall on the hot path.
    let is_dir = relative.extension().is_none();
    gitignore
        .matched_path_or_any_parents(relative, is_dir)
        .is_ignore()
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

    /// `subscribe` returns before the watcher has registered and taken its
    /// initial snapshot, and a write before that is part of the snapshot, not
    /// an event. Touch a probe until its event arrives, then drain.
    async fn wait_until_live(rx: &mut broadcast::Receiver<WorktreeEventBatch>, root: &Path) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let probe = root.join(".watcher-probe");
        for attempt in 0u32.. {
            assert!(Instant::now() < deadline, "watcher never became live");
            fs::write(&probe, attempt.to_string()).unwrap();
            if timeout(Duration::from_millis(250), rx.recv()).await.is_ok() {
                break;
            }
        }
        fs::remove_file(&probe).unwrap();
        while timeout(Duration::from_millis(400), rx.recv()).await.is_ok() {}
    }

    async fn next_event(rx: &mut broadcast::Receiver<WorktreeEventBatch>) -> Vec<WorktreeEvent> {
        let batch = timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("expected a watcher event batch")
            .expect("watcher receiver should stay open");
        batch.as_ref().clone()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn scan_keeps_unignored_build_and_dist_and_obeys_only_workspace_ignore_rules() {
        let dir = tempdir().unwrap();
        for path in [
            "build/source.rs",
            "dist/source.js",
            "nested/build/source.rs",
            ".hidden/source",
            "node_modules/pkg/source",
            "target/debug/source",
            "ignored/source",
        ] {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "source").unwrap();
        }
        fs::write(dir.path().join(".gitignore"), "ignored/\n").unwrap();
        fs::write(dir.path().join(".ignore"), "dist/\n").unwrap();
        fs::create_dir_all(dir.path().join(".git/info")).unwrap();
        fs::write(dir.path().join(".git/info/exclude"), "excluded.txt\n").unwrap();
        fs::write(dir.path().join("excluded.txt"), "ignored").unwrap();
        let snapshot = scan_root(dir.path());
        for path in [
            "build/source.rs",
            "dist/source.js",
            "nested/build/source.rs",
            ".hidden/source",
        ] {
            assert!(
                snapshot.contains_key(&dir.path().join(path)),
                "missing {path}"
            );
        }
        for path in [
            "node_modules/pkg/source",
            "target/debug/source",
            "ignored/source",
            "excluded.txt",
        ] {
            assert!(
                !snapshot.contains_key(&dir.path().join(path)),
                "unexpected {path}"
            );
        }
    }

    #[cfg(target_os = "macos")]
    fn scan_root(root: &Path) -> crate::mac_snapshot::Snapshot {
        use crate::mac_snapshot::SnapshotSource;
        workspace_source::WorkspaceSource::new(root.to_path_buf())
            .scan(root)
            .unwrap()
    }

    #[cfg(target_os = "macos")]
    fn write_tree(root: &Path, files: &[&str]) {
        for path in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "source").unwrap();
        }
    }

    /// A folder of repositories: each repository's own rules hide its
    /// virtualenv, even though the watched root has no .gitignore.
    #[cfg(target_os = "macos")]
    #[test]
    fn scan_obeys_gitignore_files_at_every_depth_with_deeper_rules_winning() {
        let dir = tempdir().unwrap();
        write_tree(
            dir.path(),
            &[
                "repo/src/main.py",
                "repo/venv/lib/site.py",
                "repo/logs/keep.log",
                "repo/logs/drop.log",
                "other/venv/lib/site.py",
            ],
        );
        fs::write(dir.path().join("repo/.gitignore"), "/venv/\n*.log\n").unwrap();
        fs::write(dir.path().join("repo/logs/.gitignore"), "!keep.log\n").unwrap();
        let snapshot = scan_root(dir.path());
        for path in [
            "repo/src/main.py",
            "repo/logs/keep.log",
            "other/venv/lib/site.py",
        ] {
            assert!(
                snapshot.contains_key(&dir.path().join(path)),
                "missing {path}"
            );
        }
        for path in ["repo/venv", "repo/venv/lib/site.py", "repo/logs/drop.log"] {
            assert!(
                !snapshot.contains_key(&dir.path().join(path)),
                "unexpected {path}"
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_unreadable_directory_does_not_fail_the_scan() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        write_tree(dir.path(), &["locked/secret", "open/file"]);
        let locked = dir.path().join("locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let snapshot = scan_root(dir.path());
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(snapshot.contains_key(&dir.path().join("open/file")));
        assert!(snapshot.contains_key(&locked));
        assert!(!snapshot.contains_key(&locked.join("secret")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_scoped_scan_reads_only_its_subtree_and_respects_ancestor_rules() {
        use crate::mac_snapshot::SnapshotSource;
        let dir = tempdir().unwrap();
        let root = dir.path();
        write_tree(root, &["a/one", "a/two/three", "b/four", "repo/venv/x"]);
        fs::write(root.join("repo/.gitignore"), "venv/\n").unwrap();
        let mut source = workspace_source::WorkspaceSource::new(root.to_path_buf());
        let scoped = source.scan(&root.join("a")).unwrap();
        let mut paths: Vec<_> = scoped
            .keys()
            .map(|path| path.strip_prefix(root).unwrap())
            .collect();
        paths.sort();
        assert_eq!(paths, ["a", "a/one", "a/two", "a/two/three"].map(Path::new));
        assert!(source.scan(&root.join("repo/venv/x")).unwrap().is_empty());
        assert!(source
            .scan(&root.join("node_modules/pkg"))
            .unwrap()
            .is_empty());
        assert!(source.scan(&root.join("missing/file")).unwrap().is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn editing_a_gitignore_rescans_its_directory_with_the_new_rules() {
        use crate::mac_snapshot::SnapshotSource;
        let dir = tempdir().unwrap();
        let root = dir.path();
        write_tree(root, &["repo/venv/x", "repo/src/y"]);
        let mut source = workspace_source::WorkspaceSource::new(root.to_path_buf());
        assert!(source
            .scan(root)
            .unwrap()
            .contains_key(&root.join("repo/venv/x")));
        fs::write(root.join("repo/.gitignore"), "venv/\n").unwrap();
        let scope = source.scope(&root.join("repo/.gitignore"));
        assert_eq!(scope, root.join("repo"));
        let rescanned = source.scan(&scope).unwrap();
        assert!(!rescanned.contains_key(&root.join("repo/venv/x")));
        assert!(rescanned.contains_key(&root.join("repo/src/y")));
        assert_eq!(source.scope(&root.join(".git/info/exclude")), root);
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
    async fn watchers_are_shared_per_path_and_reaped_when_idle() {
        let service = WorktreeWatcherService::default();
        let dir = tempdir().unwrap();

        let rx1 = service.subscribe(dir.path().to_path_buf());
        let rx2 = service.subscribe(dir.path().to_path_buf());

        wait_for_watcher_count(&service, 1).await;

        drop(rx1);
        drop(rx2);

        wait_for_watcher_count(&service, 0).await;
    }

    #[tokio::test]
    async fn emits_changes_only_for_the_matching_worktree() {
        let service = WorktreeWatcherService::default();
        let dir1 = tempdir().unwrap();
        let dir2 = tempdir().unwrap();

        let mut rx1 = service.subscribe(dir1.path().to_path_buf());
        let mut rx2 = service.subscribe(dir2.path().to_path_buf());

        wait_until_live(&mut rx1, dir1.path()).await;
        wait_until_live(&mut rx2, dir2.path()).await;

        fs::write(dir1.path().join("alpha.txt"), "hello").unwrap();

        let events = next_event(&mut rx1).await;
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

        let mut rx = service.subscribe(dir.path().to_path_buf());
        wait_until_live(&mut rx, dir.path()).await;

        // Churn inside ignored directories: must be filtered out entirely.
        fs::write(dir.path().join("node_modules/pkg/index.js"), "x").unwrap();
        fs::write(dir.path().join("target/debug/app"), "bin").unwrap();
        fs::write(dir.path().join(".git/index"), "idx").unwrap();

        assert!(
            timeout(Duration::from_millis(500), rx.recv())
                .await
                .is_err(),
            "ignored directory churn should not be forwarded"
        );

        // A real source change still comes through on the same watcher.
        fs::write(dir.path().join("main.rs"), "fn main() {}").unwrap();
        let events = next_event(&mut rx).await;
        assert!(events.iter().any(|e| e.relative_path == "main.rs"));
    }

    #[tokio::test]
    async fn rapid_writes_are_coalesced_into_a_batch() {
        let service = WorktreeWatcherService::default();
        let dir = tempdir().unwrap();

        let mut rx = service.subscribe(dir.path().to_path_buf());
        wait_until_live(&mut rx, dir.path()).await;

        for i in 0..5 {
            fs::write(dir.path().join(format!("file_{i}.txt")), "data").unwrap();
        }

        let events = next_event(&mut rx).await;
        // All five distinct files should arrive coalesced; at minimum several
        // share one batch rather than each forcing its own notification.
        let distinct = events
            .iter()
            .map(|e| e.relative_path.as_str())
            .collect::<std::collections::HashSet<_>>();
        assert!(
            distinct.len() >= 2,
            "expected rapid writes to coalesce, got {distinct:?}"
        );
    }
}
