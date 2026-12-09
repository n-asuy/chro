use std::collections::HashMap;
use std::time::Duration;

use ui_core::host::Tick;

use backend_protocol::{PathProbe, PathProbeScope};

type Key = (PathProbeScope, String);
const CAPACITY: usize = 2048;
const MISS_TTL: Duration = Duration::from_secs(30);
const RETRY_MAX: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct PathProbeCache {
    entries: HashMap<Key, Entry>,
    clock: u64,
}

struct Entry {
    result: Option<PathProbe>,
    completed: Option<Tick>,
    retry_at: Option<Tick>,
    failures: u32,
    accessed: u64,
}

impl PathProbeCache {
    pub(super) fn reserve(&mut self, key: Key, now: Tick) -> bool {
        self.clock = self.clock.wrapping_add(1);
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.accessed = self.clock;
            let ready = entry.retry_at.map_or_else(
                || {
                    entry
                        .completed
                        .is_some_and(|at| now.saturating_duration_since(at) >= MISS_TTL)
                },
                |at| now >= at,
            );
            if entry.result.is_some() || !ready {
                return false;
            }
            entry.result = None;
            entry.completed = None;
            entry.retry_at = None;
            return true;
        }
        if self.entries.len() >= CAPACITY && !self.entries.contains_key(&key) {
            if let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.accessed)
                .map(|(key, _)| key.clone())
            {
                self.entries.remove(&oldest);
            }
        }
        self.entries.insert(
            key,
            Entry {
                result: None,
                completed: None,
                retry_at: None,
                failures: 0,
                accessed: self.clock,
            },
        );
        true
    }

    pub(super) fn publish(&mut self, key: Key, result: PathProbe, now: Tick) {
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.result = result.exists.then_some(result);
            entry.completed = Some(now);
            entry.retry_at = None;
            entry.failures = 0;
        }
    }

    pub(super) fn fail(&mut self, key: &Key, now: Tick) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.result = None;
            entry.completed = None;
            entry.failures = entry.failures.saturating_add(1);
            let seconds = 1_u64 << entry.failures.saturating_sub(1).min(5);
            entry.retry_at = Some(now.saturating_add(Duration::from_secs(seconds).min(RETRY_MAX)));
        }
    }

    /// The background command drain retries failed requests even if the
    /// preview has not rendered again. Reserving here prevents duplicate
    /// requests while the retry is in flight.
    pub(super) fn ready_retries(&mut self, now: Tick) -> Vec<Key> {
        let due = self
            .entries
            .iter()
            .filter_map(|(key, entry)| entry.retry_at.filter(|at| now >= *at).map(|_| key.clone()))
            .collect::<Vec<_>>();
        due.into_iter()
            .filter(|key| self.reserve(key.clone(), now))
            .collect()
    }

    pub(super) fn snapshot(&self) -> HashMap<Key, Option<PathProbe>> {
        self.entries
            .iter()
            // Absence is unknown; only a completed probe can be a miss.
            .filter(|(_, entry)| entry.completed.is_some())
            .map(|(key, entry)| (key.clone(), entry.result.clone()))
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
        assert!(!cache.snapshot().contains_key(&key));
        cache.fail(&key, now);
        assert!(!cache.snapshot().contains_key(&key));
        cache.publish(key.clone(), missing_probe(), now);
        assert!(matches!(cache.snapshot().get(&key), Some(None)));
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
            assert!(cache.ready_retries(Tick(due.0 - 1_000)).is_empty());
            assert_eq!(cache.ready_retries(due), vec![key.clone()]);
            assert!(
                cache.ready_retries(due).is_empty(),
                "only one retry may be in flight"
            );
            now = due;
        }
        cache.publish(key.clone(), missing_probe(), now);
        assert!(cache
            .ready_retries(now.saturating_add(Duration::from_secs(60)))
            .is_empty());
        assert!(cache.reserve(key.clone(), now.saturating_add(MISS_TTL)));
        cache.fail(&key, now.saturating_add(MISS_TTL));
        assert_eq!(
            cache.ready_retries(now.saturating_add(MISS_TTL + Duration::from_secs(1))),
            vec![key]
        );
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
