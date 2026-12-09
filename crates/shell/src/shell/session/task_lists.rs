//! Session lists derived from the task feed.
//!
//! A profile holds thousands of sessions, and the shell reads these lists
//! several times per frame. Each list is rebuilt only when one of its inputs
//! changes; every other read shares the previous result.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use ::workspace::TabId;
use backend_protocol::{Task, TaskId};

use crate::shell::PendingTaskOverlay;

/// A derived session list and the generation that names its contents. Two
/// reads with the same generation saw the same list.
#[derive(Clone)]
pub(in crate::shell) struct TaskList {
    pub(in crate::shell) generation: u64,
    pub(in crate::shell) tasks: Rc<Vec<Task>>,
}

/// Remembers the last derived list and the inputs that produced it.
pub(in crate::shell) struct TaskListMemo<K> {
    last: RefCell<Option<(K, TaskList)>>,
    generations: Cell<u64>,
}

impl<K> Default for TaskListMemo<K> {
    fn default() -> Self {
        Self {
            last: RefCell::new(None),
            generations: Cell::new(0),
        }
    }
}

impl<K: PartialEq> TaskListMemo<K> {
    /// The list for `inputs`, derived again only when they differ from the
    /// inputs of the remembered list.
    pub(in crate::shell) fn get(&self, inputs: K, derive: impl FnOnce() -> Vec<Task>) -> TaskList {
        if let Some((remembered, list)) = self.last.borrow().as_ref() {
            if *remembered == inputs {
                return list.clone();
            }
        }
        let generation = self.generations.get() + 1;
        self.generations.set(generation);
        let list = TaskList {
            generation,
            tasks: Rc::new(derive()),
        };
        *self.last.borrow_mut() = Some((inputs, list.clone()));
        list
    }
}

/// The task feed compared by identity. The feed is replaced, never edited in
/// place, so the same allocation always holds the same tasks.
pub(in crate::shell) struct SameFeed(pub(in crate::shell) Rc<Vec<Task>>);

impl PartialEq for SameFeed {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// Everything the displayed session list depends on.
#[derive(PartialEq)]
pub(in crate::shell) struct DisplayInputs {
    pub(in crate::shell) feed: SameFeed,
    pub(in crate::shell) promoted_tasks: HashMap<TaskId, Task>,
    pub(in crate::shell) pending_task_rows: HashMap<TabId, PendingTaskOverlay>,
    pub(in crate::shell) title_overrides: HashMap<TaskId, String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(n: usize) -> Vec<Task> {
        Vec::with_capacity(n)
    }

    #[test]
    fn equal_inputs_share_the_remembered_list() {
        let memo = TaskListMemo::<u8>::default();
        let mut derivations = 0;
        let first = memo.get(1, || {
            derivations += 1;
            list(0)
        });
        let second = memo.get(1, || {
            derivations += 1;
            list(0)
        });
        assert_eq!(derivations, 1);
        assert_eq!(first.generation, second.generation);
        assert!(Rc::ptr_eq(&first.tasks, &second.tasks));
    }

    #[test]
    fn changed_inputs_derive_a_new_generation() {
        let memo = TaskListMemo::<u8>::default();
        let first = memo.get(1, || list(0));
        let second = memo.get(2, || list(0));
        let back = memo.get(1, || list(0));
        assert_ne!(first.generation, second.generation);
        assert_ne!(second.generation, back.generation);
    }

    #[test]
    fn a_feed_matches_only_its_own_allocation() {
        let feed = Rc::new(Vec::new());
        assert!(SameFeed(feed.clone()) == SameFeed(feed));
        assert!(SameFeed(Rc::new(Vec::new())) != SameFeed(Rc::new(Vec::new())));
    }
}
