//! Feed state the window receives only where it changed since its last pull.
//!
//! The services thread writes through these containers, which remember what
//! changed; the next feed carries exactly that, so a revision for an unrelated
//! request clones and compares none of this state.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::ops::Deref;

/// The entries of a keyed map that changed since the previous feed: the new
/// value, or `None` for a removed key.
pub type MapDelta<K, V> = HashMap<K, Option<V>>;

/// A value sent with the next feed after it changes.
#[derive(Debug, Default)]
pub(super) struct Tracked<T> {
    value: T,
    changed: bool,
}

impl<T> Deref for Tracked<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> Tracked<T> {
    /// A value the next feed carries even before it changes, because the
    /// window starts without it.
    pub(super) fn new(value: T) -> Self {
        Self {
            value,
            changed: true,
        }
    }
}

impl<T: PartialEq> Tracked<T> {
    /// Replaces the value. Returns whether it differed.
    pub(super) fn set(&mut self, value: T) -> bool {
        if self.value == value {
            return false;
        }
        self.value = value;
        self.changed = true;
        true
    }

    /// Edits the value in place; `edit` reports whether it changed anything.
    pub(super) fn update(&mut self, edit: impl FnOnce(&mut T) -> bool) -> bool {
        let changed = edit(&mut self.value);
        self.changed |= changed;
        changed
    }
}

impl<T: PartialEq> Tracked<Vec<T>> {
    /// Replaces the item `same` matches with `item`, or appends `item`.
    /// Returns whether the list changed.
    pub(super) fn upsert(&mut self, item: T, same: impl Fn(&T, &T) -> bool) -> bool {
        self.update(
            |items| match items.iter_mut().find(|held| same(held, &item)) {
                Some(held) if *held == item => false,
                Some(held) => {
                    *held = item;
                    true
                }
                None => {
                    items.push(item);
                    true
                }
            },
        )
    }
}

impl<T: Clone> Tracked<T> {
    /// The value, once after each change.
    pub(super) fn take_change(&mut self) -> Option<T> {
        std::mem::take(&mut self.changed).then(|| self.value.clone())
    }
}

/// A keyed map whose changed entries are sent with the next feed.
#[derive(Debug)]
pub(super) struct TrackedMap<K, V> {
    entries: HashMap<K, V>,
    changed: HashSet<K>,
}

impl<K, V> Default for TrackedMap<K, V> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            changed: HashSet::new(),
        }
    }
}

impl<K, V> Deref for TrackedMap<K, V> {
    type Target = HashMap<K, V>;

    fn deref(&self) -> &HashMap<K, V> {
        &self.entries
    }
}

impl<K: Eq + Hash + Clone, V: PartialEq> TrackedMap<K, V> {
    /// Sets `key` to `value`. Returns whether the entry differed.
    pub(super) fn insert(&mut self, key: K, value: V) -> bool {
        if self.entries.get(&key) == Some(&value) {
            return false;
        }
        self.changed.insert(key.clone());
        self.entries.insert(key, value);
        true
    }

    pub(super) fn remove(&mut self, key: &K) -> Option<V> {
        let removed = self.entries.remove(key)?;
        self.changed.insert(key.clone());
        Some(removed)
    }

    /// Edits the entry for `key`, if there is one; `edit` reports whether it
    /// changed anything.
    pub(super) fn update(&mut self, key: &K, edit: impl FnOnce(&mut V) -> bool) -> bool {
        let Some(value) = self.entries.get_mut(key) else {
            return false;
        };
        let changed = edit(value);
        if changed {
            self.changed.insert(key.clone());
        }
        changed
    }
}

impl<K: Eq + Hash + Clone, V: PartialEq + Default> TrackedMap<K, V> {
    /// Edits the entry for `key`, starting from the default value when there
    /// is none; a new entry counts as a change.
    pub(super) fn update_or_default(&mut self, key: K, edit: impl FnOnce(&mut V) -> bool) -> bool {
        let inserted = !self.entries.contains_key(&key);
        let changed = edit(self.entries.entry(key.clone()).or_default()) || inserted;
        if changed {
            self.changed.insert(key);
        }
        changed
    }
}

impl<K: Eq + Hash + Clone, V: Clone> TrackedMap<K, V> {
    /// The entries that changed since the last call.
    pub(super) fn take_changes(&mut self) -> MapDelta<K, V> {
        self.changed
            .drain()
            .map(|key| {
                let value = self.entries.get(&key).cloned();
                (key, value)
            })
            .collect()
    }
}

/// Applies `delta` to `map`, returning the keys it changed.
pub(crate) fn apply_map_delta<K: Eq + Hash + Clone, V>(
    map: &mut HashMap<K, V>,
    delta: MapDelta<K, V>,
) -> HashSet<K> {
    delta
        .into_iter()
        .map(|(key, value)| {
            match value {
                Some(value) => map.insert(key.clone(), value),
                None => map.remove(&key),
            };
            key
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_sent_once_after_it_changes() {
        let mut value = Tracked::<Vec<u8>>::default();
        assert_eq!(value.take_change(), None);
        assert!(!value.set(Vec::new()), "an equal value is no change");
        assert_eq!(value.take_change(), None);
        assert!(value.set(vec![1]));
        assert!(!value.update(|_| false));
        assert_eq!(value.take_change(), Some(vec![1]));
        assert_eq!(value.take_change(), None);
        assert!(value.update(|value| {
            value.push(2);
            true
        }));
        assert_eq!(value.take_change(), Some(vec![1, 2]));
    }

    #[test]
    fn a_new_value_is_sent_with_the_first_feed() {
        let mut value = Tracked::new(7);
        assert_eq!(value.take_change(), Some(7));
        assert_eq!(value.take_change(), None);
    }

    #[test]
    fn a_map_sends_only_the_entries_that_changed() {
        let mut map = TrackedMap::<u8, &str>::default();
        assert!(map.insert(1, "one"));
        assert!(map.insert(2, "two"));
        assert!(map.insert(3, "three"));
        map.take_changes();

        assert!(!map.insert(1, "one"), "an equal entry is no change");
        assert!(!map.update(&2, |_| false));
        assert!(!map.update(&9, |_| true), "a missing entry is not edited");
        assert!(map.take_changes().is_empty());

        assert!(map.update(&2, |value| {
            *value = "deux";
            true
        }));
        assert_eq!(map.remove(&3), Some("three"));
        assert_eq!(map.remove(&3), None);
        assert!(
            map.update_or_default(4, |_| false),
            "a new entry is a change"
        );
        assert!(!map.update_or_default(4, |_| false));
        assert_eq!(
            map.take_changes(),
            HashMap::from([(2, Some("deux")), (3, None), (4, Some(""))])
        );
        assert!(map.take_changes().is_empty());
    }

    #[test]
    fn applying_a_delta_reports_the_keys_it_changed() {
        let mut map = HashMap::from([(1, "one"), (2, "two")]);
        let changed = apply_map_delta(&mut map, HashMap::from([(1, None), (3, Some("three"))]));
        assert_eq!(changed, HashSet::from([1, 3]));
        assert_eq!(map, HashMap::from([(2, "two"), (3, "three")]));
    }
}
