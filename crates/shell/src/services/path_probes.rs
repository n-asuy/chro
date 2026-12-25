use std::collections::{HashMap, HashSet};
use std::time::Duration;

use ui_core::host::Tick;

use backend_protocol::{PathProbe, PathProbeScope};

use super::delta::MapDelta;

type Key = (PathProbeScope, String);
const CAPACITY: usize = 2048;
const MISS_TTL: Duration = Duration::from_secs(30);
const RETRY_MAX: Duration = Duration::from_secs(30);
const BATCH_SIZE: usize = 64;

#[derive(Default)]
pub(super) struct PathProbeCache {
    entries: HashMap<Key, Entry>,
    clock: u64,
    /// Probes whose answer the window can see changed since the last feed.
    changed: HashSet<Key>,
    versions: backend_protocol::NameIndexVersions,
}

#[derive(PartialEq)]
enum RequestState {
    Queued,
    InFlight,
    Idle,
}

struct Entry {
    result: Option<PathProbe>,
    completed: Option<Tick>,
    retry_at: Option<Tick>,
    request: RequestState,
    name_index: Option<(u64, u64)>,
    failures: u32,
    accessed: u64,
}

impl Entry {
    /// What the window sees: a completed probe's answer (`None` for a miss);
    /// nothing while the probe is pending or failed, since that is unknown.
    fn visible(&self) -> Option<Option<PathProbe>> {
        self.completed.map(|_| self.result.clone())
    }
}

impl PathProbeCache {
    pub(super) fn reserve(&mut self, key: Key, now: Tick) -> bool {
        self.clock = self.clock.wrapping_add(1);
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.accessed = self.clock;
            let ready = entry.retry_at.map_or_else(
                || {
                    // Legacy servers and direct paths have no index notifications.
                    entry.name_index.is_none()
                        && entry
                            .completed
                            .is_some_and(|at| now.saturating_duration_since(at) >= MISS_TTL)
                },
                |at| now >= at,
            );
            if entry.result.is_some() || !ready {
                return false;
            }
            if entry.completed.is_some() {
                self.changed.insert(key);
            }
            entry.result = None;
            entry.completed = None;
            entry.retry_at = None;
            entry.request = RequestState::Queued;
            return true;
        }
        if self.entries.len() >= CAPACITY && !self.entries.contains_key(&key) {
            if let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.accessed)
                .map(|(key, _)| key.clone())
            {
                if self
                    .entries
                    .remove(&oldest)
                    .is_some_and(|entry| entry.completed.is_some())
                {
                    self.changed.insert(oldest);
                }
            }
        }
        self.entries.insert(
            key,
            Entry {
                result: None,
                completed: None,
                retry_at: None,
                request: RequestState::Queued,
                name_index: None,
                failures: 0,
                accessed: self.clock,
            },
        );
        true
    }

    pub(super) fn publish(
        &mut self,
        key: Key,
        result: PathProbe,
        name_index: Option<(u64, u64)>,
        now: Tick,
    ) -> bool {
        if let Some(entry) = self.entries.get_mut(&key) {
            let before = entry.visible();
            entry.result = result.exists.then_some(result);
            entry.completed = Some(now);
            entry.request = RequestState::Idle;
            entry.name_index = name_index;
            entry.retry_at = None;
            entry.failures = 0;
            if entry.visible() != before {
                self.changed.insert(key);
                return true;
            }
        }
        false
    }

    pub(super) fn fail(&mut self, key: &Key, now: Tick) {
        if let Some(entry) = self.entries.get_mut(key) {
            if entry.completed.is_some() {
                self.changed.insert(key.clone());
            }
            entry.result = None;
            entry.completed = None;
            entry.request = RequestState::Idle;
            entry.name_index = None;
            entry.failures = entry.failures.saturating_add(1);
            let seconds = 1_u64 << entry.failures.saturating_sub(1).min(5);
            entry.retry_at = Some(now.saturating_add(Duration::from_secs(seconds).min(RETRY_MAX)));
        }
    }

    pub(super) fn update_versions(&mut self, versions: backend_protocol::NameIndexVersions) {
        self.versions = versions;
    }

    /// Re-evaluate priority each tick. Rendering a visible row touches its
    /// candidates even when already cached. Compare at dispatch so an update
    /// arriving before the old HTTP answer is just as effective as a later one.
    pub(super) fn drain(&mut self, now: Tick) -> Vec<Key> {
        let mut ready = self
            .entries
            .iter()
            .filter(|(_, entry)| match entry.request {
                RequestState::Queued => true,
                RequestState::InFlight => false,
                RequestState::Idle => {
                    entry.retry_at.is_some_and(|at| now >= at)
                        || (entry.result.is_none()
                            && entry.name_index.is_some_and(|(root, seen)| {
                                self.versions
                                    .get(&root)
                                    .is_some_and(|revision| *revision > seen)
                            }))
                }
            })
            .collect::<Vec<_>>();
        ready.sort_unstable_by_key(|(_, entry)| std::cmp::Reverse(entry.accessed));
        let Some(((scope, _), _)) = ready.first() else {
            return Vec::new();
        };
        let scope = *scope;
        let keys = ready
            .into_iter()
            .filter(|((target, _), _)| *target == scope)
            .take(BATCH_SIZE)
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in &keys {
            let entry = self.entries.get_mut(key).unwrap();
            // Keep the last miss visible until a different answer arrives.
            entry.request = RequestState::InFlight;
            entry.retry_at = None;
        }
        keys
    }

    /// The probes whose visible answer changed since the last call: the
    /// answer, or `None` when the probe became unknown again.
    pub(super) fn take_changes(&mut self) -> MapDelta<Key, Option<PathProbe>> {
        self.changed
            .drain()
            .map(|key| {
                let visible = self.entries.get(&key).and_then(Entry::visible);
                (key, visible)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pending_and_failed_probes_are_unknown_until_a_result_arrives() {
        let mut cache = PathProbeCache::default();
        let scope = PathProbeScope::Task(backend_protocol::TaskId(uuid::Uuid::from_u128(74)));
        let key = (scope, "out/shot.png".to_string());
        let now = Tick(1_000_000);
        assert!(cache.reserve(key.clone(), now));
        assert!(
            cache.take_changes().is_empty(),
            "a pending probe is unknown"
        );
        cache.fail(&key, now);
        assert!(cache.take_changes().is_empty(), "a failed probe is unknown");
        cache.publish(key.clone(), missing_probe(), None, now);
        assert_eq!(
            cache.take_changes(),
            HashMap::from([(key.clone(), Some(None))])
        );
        cache.publish(key.clone(), missing_probe(), None, now);
        assert!(
            cache.take_changes().is_empty(),
            "the same answer is no change"
        );
        assert!(cache.reserve(key.clone(), now.saturating_add(MISS_TTL)));
        assert_eq!(
            cache.take_changes(),
            HashMap::from([(key, None)]),
            "an expired miss is unknown again"
        );
    }

    fn missing_probe() -> PathProbe {
        PathProbe {
            exists: false,
            kind: None,
            absolute_path: None,
            root: None,
            relative_path: None,
            line: None,
            column: None,
        }
    }

    #[test]
    fn failed_probes_retry_with_exponential_backoff_capped_at_thirty_seconds() {
        let mut cache = PathProbeCache::default();
        let scope = PathProbeScope::Task(backend_protocol::TaskId(uuid::Uuid::from_u128(74)));
        let key = (scope, "out/shot.png".to_string());
        let mut now = Tick(1_000_000);
        assert!(cache.reserve(key.clone(), now));
        for seconds in [1, 2, 4, 8, 16, 30, 30] {
            cache.fail(&key, now);
            let due = now.saturating_add(Duration::from_secs(seconds));
            assert!(!cache.reserve(key.clone(), Tick(due.0 - 1_000)));
            assert!(cache.drain(Tick(due.0 - 1_000)).is_empty());
            assert_eq!(cache.drain(due), vec![key.clone()]);
            assert!(
                cache.drain(due).is_empty(),
                "only one retry may be in flight"
            );
            now = due;
        }
        cache.publish(key.clone(), missing_probe(), None, now);
        assert!(cache
            .drain(now.saturating_add(Duration::from_secs(60)))
            .is_empty());
        assert!(cache.reserve(key.clone(), now.saturating_add(MISS_TTL)));
        cache.fail(&key, now.saturating_add(MISS_TTL));
        assert_eq!(
            cache.drain(now.saturating_add(MISS_TTL + Duration::from_secs(1))),
            vec![key]
        );
    }

    #[test]
    fn a_newer_revision_of_another_root_does_not_retry_a_miss() {
        let mut cache = PathProbeCache::default();
        let scope = PathProbeScope::Task(backend_protocol::TaskId(uuid::Uuid::from_u128(74)));
        let key = (scope, "out.pptx".to_string());
        let now = Tick(1_000_000);
        cache.reserve(key.clone(), now);
        cache.publish(key, missing_probe(), Some((17, 1)), now);
        cache.update_versions([(17, 1), (18, 42)].into());
        assert!(cache.drain(now).is_empty());
    }

    #[test]
    fn index_update_before_the_miss_response_is_not_lost_or_replayed() {
        let mut cache = PathProbeCache::default();
        let scope = PathProbeScope::Task(backend_protocol::TaskId(uuid::Uuid::from_u128(74)));
        let key = (scope, "out.pptx".to_string());
        let now = Tick(1_000_000);
        cache.reserve(key.clone(), now);
        assert_eq!(cache.drain(now), vec![key.clone()]);
        cache.update_versions([(17, 3)].into());
        assert!(cache.drain(now).is_empty());
        cache.publish(key.clone(), missing_probe(), Some((17, 1)), now);
        cache.take_changes();
        assert_eq!(cache.drain(now), vec![key.clone()]);
        assert!(cache.drain(now).is_empty());
        assert!(!cache.publish(key.clone(), missing_probe(), Some((17, 3)), now));
        assert!(cache.take_changes().is_empty());
        cache.update_versions([(17, 3)].into());
        assert!(!cache.reserve(key, now.saturating_add(MISS_TTL)));
        assert!(cache.drain(now).is_empty());
    }

    #[test]
    fn misses_expire_and_reservations_are_bounded() {
        let mut cache = PathProbeCache::default();
        let scope = PathProbeScope::Project(backend_protocol::ProjectId(uuid::Uuid::from_u128(27)));
        let now = Tick(1_000_000);
        let key = (scope, "new.md".to_string());
        assert!(cache.reserve(key.clone(), now));
        assert!(!cache.reserve(key.clone(), now.saturating_add(MISS_TTL)));
        cache.entries.get_mut(&key).unwrap().completed = Some(now);
        assert!(!cache.reserve(key.clone(), now.saturating_add(Duration::from_secs(29))));
        assert!(cache.reserve(key.clone(), now.saturating_add(MISS_TTL)));
        for i in 0..CAPACITY * 2 {
            cache.reserve((scope, i.to_string()), now);
        }
        assert_eq!(cache.entries.len(), CAPACITY);
    }
}
