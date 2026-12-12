//! Watcher-driven frontmatter index per project root.
//!
//! [`index_project`](crate::index_project) walks the whole project and reads
//! and parses the frontmatter of every matching file on every query. This
//! cache keeps, per root, the set of files the worktree contains (as the
//! shared worktree ignore policy defines it) and the parsed frontmatter of the
//! files queries have read. The root's subscription to the shared worktree
//! watcher names every changed path; a query applies the queued changes,
//! re-reading exactly those paths, instead of walking the tree or comparing
//! timestamps. A content change is therefore seen even when it keeps the
//! file's modification time.
//!
//! A root is walked when it is first queried, and again only when its change
//! feed cannot say what changed: a resync, a lagged subscriber, an ignore
//! policy change, or a watcher that is not live (then every query walks, which
//! is what an uncached query does).
//!
//! The cache is shared (interior-mutable), keyed by root, and bounded:
//! least-recently-used roots beyond the byte or root budget are dropped with
//! their subscriptions.

use std::collections::{BTreeMap, HashMap};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, SecondsFormat, Utc};
use filesystem::{IgnorePolicy, WorktreeEventSource, WorktreeSubscription};
use indexmap::IndexMap;
use serde_json::Value as JsonValue;
use tokio::sync::broadcast::error::TryRecvError;

use crate::error::CbaseError;
use crate::glob::DatasetMatcher;
use crate::types::{CbaseDataset, CbaseRow};
use document::frontmatter::read_file_properties;

const MAX_CACHED_BYTES: usize = 64 * 1024 * 1024;
const MAX_CACHED_ROOTS: usize = 16;
/// Bookkeeping per listed file beyond its path.
const ENTRY_OVERHEAD: usize = 48;

#[derive(Clone, Copy, Debug)]
struct Limits {
    max_bytes: usize,
    max_roots: usize,
}

/// A listed file's frontmatter, read on first use.
enum Entry {
    Unread,
    Parsed(ParsedFile),
    /// Could not be read; read again only after it changes.
    Unreadable,
}

struct ParsedFile {
    modified_at: Option<String>,
    values: IndexMap<String, JsonValue>,
    bytes: usize,
}

/// One root's file list, kept current by its subscription.
struct RootIndex {
    root: PathBuf,
    events: Arc<dyn WorktreeEventSource>,
    subscription: WorktreeSubscription,
    policy: IgnorePolicy,
    /// The list is complete and every later change is queued on the
    /// subscription.
    synced: bool,
    policy_generation: u64,
    /// Relative `/`-separated path -> entry.
    files: BTreeMap<String, Entry>,
}

impl RootIndex {
    fn new(root: &Path, events: Arc<dyn WorktreeEventSource>) -> Self {
        let subscription = events.subscribe(root);
        Self {
            root: root.to_path_buf(),
            events,
            subscription,
            policy: IgnorePolicy::new(root),
            synced: false,
            policy_generation: 0,
            files: BTreeMap::new(),
        }
    }

    /// Bring the list up to date: replay queued changes, or walk when the
    /// queue cannot say what changed.
    fn refresh(&mut self) -> Result<(), CbaseError> {
        if self.synced {
            let mut changed = Vec::new();
            let mut full = false;
            loop {
                match self.subscription.try_recv() {
                    Ok(batch) => {
                        for event in batch.iter() {
                            if event.is_resync() {
                                full = true;
                            } else {
                                changed.push(event.relative_path.clone());
                            }
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Lagged(_)) => full = true,
                    Err(TryRecvError::Closed) => {
                        // The watcher is gone; start over with a new one.
                        self.subscription = self.events.subscribe(&self.root);
                        full = true;
                        break;
                    }
                }
            }
            if self.subscription.policy_generation() != self.policy_generation {
                full = true;
            }
            if !full {
                for relative in changed {
                    self.rescan(&relative)?;
                }
                return Ok(());
            }
        }
        self.walk_all()
    }

    fn walk_all(&mut self) -> Result<(), CbaseError> {
        // Read before the walk: a change after this point is queued.
        let live = self.subscription.is_live();
        self.policy_generation = self.subscription.policy_generation();
        while matches!(
            self.subscription.try_recv(),
            Ok(_) | Err(TryRecvError::Lagged(_))
        ) {}
        self.policy = IgnorePolicy::new(&self.root);
        self.files.clear();
        let root = self.root.clone();
        self.list(&root)?;
        self.synced = live;
        Ok(())
    }

    /// Forget everything at and below `relative`, then list what is there now.
    fn rescan(&mut self, relative: &str) -> Result<(), CbaseError> {
        let path = self.root.join(relative);
        self.policy.note_change(&path);
        self.files.remove(relative);
        let prefix = format!("{relative}/");
        let below: Vec<String> = self
            .files
            .range(prefix.clone()..)
            .take_while(|(key, _)| key.starts_with(&prefix))
            .map(|(key, _)| key.clone())
            .collect();
        for key in below {
            self.files.remove(&key);
        }
        self.list(&path)
    }

    fn list(&mut self, scope: &Path) -> Result<(), CbaseError> {
        let root = &self.root;
        let files = &mut self.files;
        self.policy.walk(scope, |entry| {
            if !entry.ignored && entry.metadata.is_file() {
                if let Ok(relative) = entry.path.strip_prefix(root) {
                    files.insert(to_relative_string(relative), Entry::Unread);
                }
            }
            ControlFlow::Continue(())
        })?;
        Ok(())
    }

    /// The rows matching `matcher`, reading frontmatter on first use. Also
    /// returns the root's estimated size.
    fn rows(&mut self, matcher: &DatasetMatcher) -> (Vec<CbaseRow>, usize) {
        let mut rows = Vec::new();
        let mut bytes = 0;
        for (relative_path, entry) in self.files.iter_mut() {
            bytes += relative_path.len() + ENTRY_OVERHEAD;
            if matcher.matches(relative_path) {
                if matches!(entry, Entry::Unread) {
                    *entry = read_entry(&self.root.join(relative_path));
                }
                if let Entry::Parsed(parsed) = entry {
                    rows.push(CbaseRow {
                        file_path: relative_path.clone(),
                        display_name: document::name::display_name(relative_path),
                        modified_at: parsed.modified_at.clone(),
                        values: parsed.values.clone(),
                    });
                }
            }
            if let Entry::Parsed(parsed) = entry {
                bytes += parsed.bytes;
            }
        }
        (rows, bytes)
    }
}

fn read_entry(path: &Path) -> Entry {
    // Only the leading frontmatter block is needed; never read the body.
    let Ok(values) = read_file_properties(path) else {
        return Entry::Unreadable;
    };
    let modified_at = path
        .metadata()
        .ok()
        .and_then(|metadata| metadata.modified().ok())
        .map(|time| DateTime::<Utc>::from(time).to_rfc3339_opts(SecondsFormat::Millis, true));
    let bytes = modified_at.as_ref().map_or(0, String::len)
        + serde_json::to_vec(&values).map_or(0, |encoded| encoded.len());
    Entry::Parsed(ParsedFile {
        modified_at,
        values,
        bytes,
    })
}

struct Slot {
    index: Arc<Mutex<RootIndex>>,
    bytes: usize,
    last_used: u64,
}

#[derive(Default)]
struct Slots {
    map: HashMap<PathBuf, Slot>,
    clock: u64,
}

impl Slots {
    /// Drop least-recently-used roots until the budget holds; `keep` stays.
    fn evict(&mut self, limits: Limits, keep: &Path) {
        loop {
            let total: usize = self.map.values().map(|slot| slot.bytes).sum();
            if total <= limits.max_bytes && self.map.len() <= limits.max_roots {
                return;
            }
            let Some(victim) = self
                .map
                .iter()
                .filter(|(root, _)| root.as_path() != keep)
                .min_by_key(|(_, slot)| slot.last_used)
                .map(|(root, _)| root.clone())
            else {
                return;
            };
            self.map.remove(&victim);
        }
    }
}

struct Inner {
    events: Arc<dyn WorktreeEventSource>,
    slots: Mutex<Slots>,
    limits: Limits,
}

/// Process-wide frontmatter index cache. Cloneable handle over shared state.
#[derive(Clone)]
pub struct CbaseIndexCache {
    inner: Arc<Inner>,
}

impl CbaseIndexCache {
    /// A cache whose roots follow `events`. Queries must run where a Tokio
    /// runtime is reachable (a blocking task is), since subscribing may start
    /// a watcher.
    pub fn new(events: Arc<dyn WorktreeEventSource>) -> Self {
        Self::with_limits(
            events,
            Limits {
                max_bytes: MAX_CACHED_BYTES,
                max_roots: MAX_CACHED_ROOTS,
            },
        )
    }

    fn with_limits(events: Arc<dyn WorktreeEventSource>, limits: Limits) -> Self {
        Self {
            inner: Arc::new(Inner {
                events,
                slots: Mutex::new(Slots::default()),
                limits,
            }),
        }
    }

    /// The rows of `root` matching `dataset`, sorted by path. Blocking: may
    /// read changed files and, when the root is cold, walk it.
    pub fn index_project(
        &self,
        root: &Path,
        dataset: &CbaseDataset,
    ) -> Result<Vec<CbaseRow>, CbaseError> {
        let index = {
            let mut slots = self.inner.slots.lock().unwrap();
            slots.clock += 1;
            let clock = slots.clock;
            let slot = slots.map.entry(root.to_path_buf()).or_insert_with(|| Slot {
                index: Arc::new(Mutex::new(RootIndex::new(root, self.inner.events.clone()))),
                bytes: 0,
                last_used: clock,
            });
            slot.last_used = clock;
            slot.index.clone()
        };

        let (rows, bytes) = {
            let mut index = index.lock().unwrap();
            index.refresh()?;
            index.rows(&DatasetMatcher::new(dataset))
        };

        let mut slots = self.inner.slots.lock().unwrap();
        if let Some(slot) = slots.map.get_mut(root) {
            slot.bytes = bytes;
        }
        slots.evict(self.inner.limits, root);
        // Rows come from an ordered map, so they are sorted by path.
        Ok(rows)
    }
}

fn to_relative_string(relative: &Path) -> String {
    relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use filesystem::{Readiness, WorktreeEvent, WorktreeEventKind, WorktreeFeed};
    use serde_json::json;
    use std::fs;
    use std::time::{Duration, SystemTime};
    use tempfile::tempdir;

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
    }

    impl WorktreeEventSource for Feeds {
        fn subscribe(&self, root: &Path) -> WorktreeSubscription {
            self.feed(root).subscribe()
        }
    }

    fn dataset(include: &[&str]) -> CbaseDataset {
        CbaseDataset {
            include: include.iter().map(|s| s.to_string()).collect(),
            exclude: None,
        }
    }

    fn cache() -> (Arc<Feeds>, CbaseIndexCache) {
        let feeds = Arc::new(Feeds::default());
        (feeds.clone(), CbaseIndexCache::new(feeds))
    }

    fn publish(feed: &WorktreeFeed, kind: WorktreeEventKind, path: &str) {
        feed.publish(Arc::new(vec![WorktreeEvent {
            kind,
            relative_path: path.to_string(),
            is_dir: false,
        }]));
    }

    fn titles(cache: &CbaseIndexCache, root: &Path) -> Vec<(String, JsonValue)> {
        cache
            .index_project(root, &dataset(&["**/*.md"]))
            .unwrap()
            .into_iter()
            .map(|row| {
                let title = row.values.get("title").cloned().unwrap_or(JsonValue::Null);
                (row.file_path, title)
            })
            .collect()
    }

    #[test]
    fn indexes_matching_files_sorted_by_path() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("b.md"), "---\ntitle: B\n---\n").unwrap();
        fs::write(root.join("a.md"), "---\ntitle: A\n---\n").unwrap();
        let (_feeds, cache) = cache();
        assert_eq!(
            titles(&cache, root),
            [("a.md".into(), json!("A")), ("b.md".into(), json!("B"))]
        );
    }

    /// A warm root is not walked: a file nobody reported is not listed, and
    /// once its change is reported it is.
    #[test]
    fn a_warm_root_learns_about_files_from_its_events_only() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("a.md"), "---\ntitle: A\n---\n").unwrap();
        let (feeds, cache) = cache();
        assert_eq!(titles(&cache, root).len(), 1);

        fs::create_dir(root.join("notes")).unwrap();
        fs::write(root.join("notes/b.md"), "---\ntitle: B\n---\n").unwrap();
        assert_eq!(titles(&cache, root).len(), 1, "no walk while warm");

        publish(&feeds.feed(root), WorktreeEventKind::Created, "notes");
        assert_eq!(
            titles(&cache, root),
            [
                ("a.md".into(), json!("A")),
                ("notes/b.md".into(), json!("B"))
            ]
        );

        fs::remove_dir_all(root.join("notes")).unwrap();
        publish(&feeds.feed(root), WorktreeEventKind::Deleted, "notes");
        assert_eq!(titles(&cache, root), [("a.md".into(), json!("A"))]);
    }

    /// The cache follows the reported path, not the timestamp: a rewrite that
    /// keeps the modification time is still re-read.
    #[test]
    fn a_reported_change_is_reread_even_with_the_same_mtime() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let file = root.join("a.md");
        fs::write(&file, "---\ntitle: First\n---\n").unwrap();
        let fixed = SystemTime::now() - Duration::from_secs(3600);
        filetime::set_file_mtime(&file, filetime::FileTime::from_system_time(fixed)).unwrap();
        let (feeds, cache) = cache();
        assert_eq!(titles(&cache, root), [("a.md".into(), json!("First"))]);

        fs::write(&file, "---\ntitle: Other\n---\n").unwrap();
        filetime::set_file_mtime(&file, filetime::FileTime::from_system_time(fixed)).unwrap();
        publish(&feeds.feed(root), WorktreeEventKind::Modified, "a.md");
        assert_eq!(titles(&cache, root), [("a.md".into(), json!("Other"))]);
    }

    #[test]
    fn a_resync_or_policy_change_walks_again() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("drafts")).unwrap();
        fs::write(root.join("drafts/a.md"), "---\ntitle: A\n---\n").unwrap();
        fs::write(root.join(".gitignore"), "drafts/\n").unwrap();
        let (feeds, cache) = cache();
        let feed = feeds.feed(root);
        assert!(titles(&cache, root).is_empty());

        fs::write(root.join(".gitignore"), "").unwrap();
        feed.bump_policy_generation();
        assert_eq!(titles(&cache, root).len(), 1);

        fs::write(root.join("b.md"), "---\ntitle: B\n---\n").unwrap();
        feed.publish(Arc::new(vec![WorktreeEvent {
            kind: WorktreeEventKind::Modified,
            relative_path: String::new(),
            is_dir: true,
        }]));
        assert_eq!(titles(&cache, root).len(), 2);
    }

    /// Without a live watcher nothing would report changes, so every query
    /// walks.
    #[test]
    fn a_root_without_a_live_watcher_walks_every_query() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let feeds = Arc::new(Feeds::default());
        feeds
            .feeds
            .lock()
            .unwrap()
            .insert(root.to_path_buf(), WorktreeFeed::new());
        let cache = CbaseIndexCache::new(feeds);
        assert!(titles(&cache, root).is_empty());
        fs::write(root.join("a.md"), "---\ntitle: A\n---\n").unwrap();
        assert_eq!(titles(&cache, root).len(), 1);
    }

    #[test]
    fn respects_dataset_glob_and_the_worktree_policy() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        for path in [
            "tasks/x.md",
            "other.md",
            ".claude/notes/n.md",
            "node_modules/p/r.md",
        ] {
            fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            fs::write(root.join(path), "---\ntitle: X\n---\n").unwrap();
        }
        let (_feeds, cache) = cache();
        let rows = cache
            .index_project(root, &dataset(&["tasks/**/*.md"]))
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].file_path, "tasks/x.md");
        let all: Vec<String> = titles(&cache, root)
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        assert_eq!(all, [".claude/notes/n.md", "other.md", "tasks/x.md"]);
    }

    /// Roots past the budget are dropped least recently used first, together
    /// with their subscriptions.
    #[test]
    fn the_least_recently_used_root_is_dropped_with_its_subscription() {
        let dirs: Vec<_> = (0..3).map(|_| tempdir().unwrap()).collect();
        for dir in &dirs {
            fs::write(dir.path().join("a.md"), "---\ntitle: A\n---\n").unwrap();
        }
        let feeds = Arc::new(Feeds::default());
        let cache = CbaseIndexCache::with_limits(
            feeds.clone(),
            Limits {
                max_bytes: usize::MAX,
                max_roots: 2,
            },
        );
        titles(&cache, dirs[0].path());
        titles(&cache, dirs[1].path());
        titles(&cache, dirs[0].path());
        titles(&cache, dirs[2].path());
        assert_eq!(feeds.feed(dirs[1].path()).subscriber_count(), 0);
        assert_eq!(feeds.feed(dirs[0].path()).subscriber_count(), 1);
        assert_eq!(feeds.feed(dirs[2].path()).subscriber_count(), 1);
    }
}
