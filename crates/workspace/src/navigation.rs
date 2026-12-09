//! Back/forward history over the surfaces a window has visited.
//!
//! The history is a cursor into a list of visited surfaces, exactly like a
//! browser's session history: visiting a new surface truncates whatever was
//! ahead of the cursor, and stepping back keeps that tail reachable until the
//! next visit replaces it. Entries name a tab inside one project's layout, so
//! the history survives project switches: the key is the same one persisted
//! layouts are stored under.
//!
//! The model never inspects layouts itself. Callers decide which entries still
//! resolve to a live surface and pass that judgement in, which keeps this file
//! free of workspace plumbing and directly testable.

use crate::ids::TabId;

/// How many surfaces a window remembers. Deep enough that a day of jumping
/// between sessions stays reachable, shallow enough to stay a rounding error
/// in memory.
const HISTORY_LIMIT: usize = 64;

/// One visited surface: the tab that was active and the project whose layout
/// owns it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationEntry {
    /// Project key, as persisted layouts are keyed. Empty while no project is
    /// attached to the window.
    pub project_key: String,
    pub tab: TabId,
}

impl NavigationEntry {
    pub fn new(project_key: impl Into<String>, tab: TabId) -> Self {
        Self {
            project_key: project_key.into(),
            tab,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NavigationHistory {
    entries: Vec<NavigationEntry>,
    cursor: usize,
}

impl NavigationHistory {
    pub fn entries(&self) -> &[NavigationEntry] {
        &self.entries
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn entry(&self, index: usize) -> Option<&NavigationEntry> {
        self.entries.get(index)
    }

    pub fn current(&self) -> Option<&NavigationEntry> {
        self.entries.get(self.cursor)
    }

    /// Record the surface the window is showing now. Re-observing the current
    /// surface is a no-op, so callers can hand the current location over on
    /// every frame instead of instrumenting every path that opens a tab.
    pub fn visit(&mut self, entry: NavigationEntry) {
        if self.current() == Some(&entry) {
            return;
        }
        self.entries.truncate(self.cursor.saturating_add(1));
        self.entries.push(entry);
        let overflow = self.entries.len().saturating_sub(HISTORY_LIMIT);
        if overflow > 0 {
            self.entries.drain(..overflow);
        }
        self.cursor = self.entries.len() - 1;
    }

    /// Make `entry` the whole history: the window starts here, with nothing
    /// behind or ahead of it.
    pub fn start_at(&mut self, entry: NavigationEntry) {
        self.entries = vec![entry];
        self.cursor = 0;
    }

    /// Index of the nearest earlier entry that `live` accepts.
    pub fn back_target(&self, live: impl Fn(&NavigationEntry) -> bool) -> Option<usize> {
        (0..self.cursor)
            .rev()
            .find(|index| live(&self.entries[*index]))
    }

    /// Index of the nearest later entry that `live` accepts.
    pub fn forward_target(&self, live: impl Fn(&NavigationEntry) -> bool) -> Option<usize> {
        (self.cursor.saturating_add(1)..self.entries.len())
            .find(|index| live(&self.entries[*index]))
    }

    /// Move the cursor onto an entry the caller is about to restore.
    pub fn jump_to(&mut self, index: usize) -> Option<&NavigationEntry> {
        if index >= self.entries.len() {
            return None;
        }
        self.cursor = index;
        self.entries.get(index)
    }

    /// Forget surfaces that no longer exist. Runs of the same surface left
    /// behind by the removal collapse, so a closed tab cannot leave a back
    /// step that lands where the window already is.
    pub fn retain(&mut self, keep: impl Fn(&NavigationEntry) -> bool) {
        let previous_cursor = self.cursor;
        let mut kept: Vec<NavigationEntry> = Vec::with_capacity(self.entries.len());
        let mut cursor = 0;
        for (index, entry) in self.entries.drain(..).enumerate() {
            if !keep(&entry) {
                continue;
            }
            if kept.last() == Some(&entry) {
                if index <= previous_cursor {
                    cursor = kept.len().saturating_sub(1);
                }
                continue;
            }
            if index <= previous_cursor {
                cursor = kept.len();
            }
            kept.push(entry);
        }
        self.entries = kept;
        self.cursor = cursor.min(self.entries.len().saturating_sub(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(tab: TabId) -> NavigationEntry {
        NavigationEntry::new("/repo", tab)
    }

    fn alive(_: &NavigationEntry) -> bool {
        true
    }

    #[test]
    fn a_fresh_history_has_nowhere_to_go() {
        let history = NavigationHistory::default();
        assert_eq!(history.current(), None);
        assert_eq!(history.back_target(alive), None);
        assert_eq!(history.forward_target(alive), None);
    }

    #[test]
    fn starting_at_a_surface_forgets_everything_before_and_after() {
        let (first, second, third) = (TabId::new(), TabId::new(), TabId::new());
        let mut history = NavigationHistory::default();
        history.visit(entry(first));
        history.visit(entry(second));
        history.start_at(entry(third));
        assert_eq!(history.entries(), [entry(third)]);
        assert_eq!(history.current(), Some(&entry(third)));
        assert_eq!(history.back_target(alive), None);
        assert_eq!(history.forward_target(alive), None);
    }

    #[test]
    fn visiting_the_same_surface_twice_does_not_stack_it() {
        let tab = TabId::new();
        let mut history = NavigationHistory::default();
        history.visit(entry(tab));
        history.visit(entry(tab));
        assert_eq!(history.entries().len(), 1);
        assert_eq!(history.back_target(alive), None);
    }

    #[test]
    fn back_and_forward_walk_the_visited_surfaces() {
        let (first, second, third) = (TabId::new(), TabId::new(), TabId::new());
        let mut history = NavigationHistory::default();
        history.visit(entry(first));
        history.visit(entry(second));
        history.visit(entry(third));

        let back = history.back_target(alive).expect("second is behind third");
        assert_eq!(history.jump_to(back), Some(&entry(second)));
        let back = history.back_target(alive).expect("first is behind second");
        assert_eq!(history.jump_to(back), Some(&entry(first)));
        assert_eq!(history.back_target(alive), None);

        let forward = history.forward_target(alive).expect("second is ahead");
        assert_eq!(history.jump_to(forward), Some(&entry(second)));
        let forward = history.forward_target(alive).expect("third is ahead");
        assert_eq!(history.jump_to(forward), Some(&entry(third)));
        assert_eq!(history.forward_target(alive), None);
    }

    #[test]
    fn visiting_after_stepping_back_drops_the_abandoned_tail() {
        let (first, second, third) = (TabId::new(), TabId::new(), TabId::new());
        let mut history = NavigationHistory::default();
        history.visit(entry(first));
        history.visit(entry(second));
        let back = history.back_target(alive).expect("first is behind second");
        history.jump_to(back);

        history.visit(entry(third));
        assert_eq!(history.forward_target(alive), None);
        assert_eq!(
            history.entries(),
            [entry(first), entry(third)],
            "the abandoned branch is gone"
        );
    }

    #[test]
    fn re_visiting_the_surface_a_step_landed_on_keeps_the_tail() {
        let (first, second) = (TabId::new(), TabId::new());
        let mut history = NavigationHistory::default();
        history.visit(entry(first));
        history.visit(entry(second));
        let back = history.back_target(alive).expect("first is behind second");
        history.jump_to(back);

        // The window re-observes where the step landed on the next frame.
        history.visit(entry(first));
        assert!(history.forward_target(alive).is_some());
    }

    #[test]
    fn dead_surfaces_are_stepped_over() {
        let (first, second, third) = (TabId::new(), TabId::new(), TabId::new());
        let mut history = NavigationHistory::default();
        history.visit(entry(first));
        history.visit(entry(second));
        history.visit(entry(third));

        let back = history
            .back_target(|candidate| candidate.tab != second)
            .expect("first is still live");
        assert_eq!(history.jump_to(back), Some(&entry(first)));
    }

    #[test]
    fn closing_a_surface_forgets_it_and_keeps_the_cursor_in_place() {
        let (first, second, third) = (TabId::new(), TabId::new(), TabId::new());
        let mut history = NavigationHistory::default();
        history.visit(entry(first));
        history.visit(entry(second));
        history.visit(entry(third));

        history.retain(|candidate| candidate.tab != second);
        assert_eq!(history.entries(), [entry(first), entry(third)]);
        assert_eq!(history.current(), Some(&entry(third)));
        let back = history.back_target(alive).expect("first survived");
        assert_eq!(history.jump_to(back), Some(&entry(first)));
    }

    #[test]
    fn forgetting_a_surface_collapses_the_neighbours_it_sat_between() {
        let (first, second) = (TabId::new(), TabId::new());
        let mut history = NavigationHistory::default();
        history.visit(entry(first));
        history.visit(entry(second));
        history.visit(entry(first));

        history.retain(|candidate| candidate.tab != second);
        assert_eq!(history.entries(), [entry(first)]);
        assert_eq!(history.back_target(alive), None);
    }

    #[test]
    fn forgetting_the_current_surface_leaves_the_cursor_on_the_previous_one() {
        let (first, second) = (TabId::new(), TabId::new());
        let mut history = NavigationHistory::default();
        history.visit(entry(first));
        history.visit(entry(second));

        history.retain(|candidate| candidate.tab != second);
        assert_eq!(history.current(), Some(&entry(first)));
        assert_eq!(history.forward_target(alive), None);
    }

    #[test]
    fn another_project_keeps_its_own_surfaces_in_the_same_history() {
        let (here, there) = (TabId::new(), TabId::new());
        let mut history = NavigationHistory::default();
        history.visit(NavigationEntry::new("/repo", here));
        history.visit(NavigationEntry::new("/other", there));

        history.retain(|candidate| candidate.project_key != "/repo" || candidate.tab != here);
        assert_eq!(history.entries(), [NavigationEntry::new("/other", there)]);
    }

    #[test]
    fn the_oldest_surfaces_fall_off_the_end() {
        let mut history = NavigationHistory::default();
        let tabs = (0..HISTORY_LIMIT + 8)
            .map(|_| TabId::new())
            .collect::<Vec<_>>();
        for tab in &tabs {
            history.visit(entry(*tab));
        }
        assert_eq!(history.entries().len(), HISTORY_LIMIT);
        assert_eq!(history.entries()[0], entry(tabs[8]));
        assert_eq!(history.current(), Some(&entry(*tabs.last().unwrap())));
    }
}
