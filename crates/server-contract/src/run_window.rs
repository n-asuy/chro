//! A client's copy of a task's runs, read through a windowed run stream.
//!
//! The stream opens with the newest runs ([`crate::TURN_PAGE_SIZE`] of them)
//! and then sends a change per run, for every run of the task. The client
//! holds a contiguous range, newest first, down to a floor (its oldest run):
//! turn pages read just older than the floor extend it, and a change to a run
//! below the floor is ignored, since the range does not reach that run. A run
//! read on its own (a deep link, a fork's anchor) is held too, without moving
//! the floor, so it never makes the range look complete where it is not.
//!
//! Rows are newest first by (`created_at`, id), the order of the server's
//! pages. The type is generic over the row so each client keeps its own run
//! type.

use std::sync::Arc;

use chrono::{DateTime, Utc};

/// What orders a row in a run window: newest first by time, then id.
pub trait WindowRow: Clone {
    /// The row's identity. Ids of one time order as the server's pages do.
    type Id: Ord + Clone + std::fmt::Debug;

    fn window_id(&self) -> Self::Id;
    fn window_time(&self) -> DateTime<Utc>;

    fn window_key(&self) -> (DateTime<Utc>, Self::Id) {
        (self.window_time(), self.window_id())
    }
}

impl WindowRow for crate::Run {
    type Id = crate::RunId;

    fn window_id(&self) -> crate::RunId {
        self.id
    }

    fn window_time(&self) -> DateTime<Utc> {
        self.created_at
    }
}

/// The runs a client holds of one task. Cloning shares the rows.
#[derive(Debug, Clone, PartialEq)]
pub struct RunWindow<R: WindowRow> {
    rows: Arc<Vec<R>>,
    floor: Option<(DateTime<Utc>, R::Id)>,
    has_older: bool,
}

impl<R: WindowRow> Default for RunWindow<R> {
    fn default() -> Self {
        Self {
            rows: Arc::default(),
            floor: None,
            has_older: false,
        }
    }
}

impl<R: WindowRow> RunWindow<R> {
    /// The window a stream snapshot opens: `rows` are the newest runs, and
    /// `has_older` says whether the task has older ones.
    pub fn from_snapshot(mut rows: Vec<R>, has_older: bool) -> Self {
        sort_newest_first(&mut rows);
        let floor = rows.last().map(WindowRow::window_key);
        Self {
            rows: Arc::new(rows),
            floor,
            has_older,
        }
    }

    /// Takes a (re)connection's snapshot. Held runs older than it stay held
    /// on their own: the snapshot says nothing about them.
    pub fn reset(&mut self, rows: Vec<R>, has_older: bool) {
        let mut next = Self::from_snapshot(rows, has_older);
        if has_older {
            let older = self
                .rows
                .iter()
                .filter(|row| {
                    next.floor
                        .as_ref()
                        .is_some_and(|floor| row.window_key() < *floor)
                })
                .cloned()
                .collect();
            next.hold(older);
        }
        *self = next;
    }

    /// Every held run, newest first: the contiguous range and runs read on
    /// their own.
    pub fn rows(&self) -> &[R] {
        &self.rows
    }

    /// The contiguous range, newest first: every run of the task from the
    /// newest down to the floor.
    pub fn contiguous(&self) -> impl Iterator<Item = &R> + Clone {
        self.rows.iter().filter(|row| {
            self.floor
                .as_ref()
                .is_none_or(|floor| row.window_key() >= *floor)
        })
    }

    /// Whether the contiguous range reaches back to `at`: a run or session
    /// from then on belongs to it.
    pub fn reaches(&self, at: DateTime<Utc>) -> bool {
        !self.has_older || self.floor.as_ref().is_none_or(|(floor, _)| at >= *floor)
    }

    /// The task has runs older than the contiguous range.
    pub fn has_older(&self) -> bool {
        self.has_older
    }

    /// The oldest run of the contiguous range: the cursor of the next page.
    pub fn floor_id(&self) -> Option<R::Id> {
        self.floor.as_ref().map(|(_, id)| id.clone())
    }

    /// Whether `row` belongs in the window: a held run, or one at or above
    /// the floor. Below the floor lies only what the range does not reach.
    fn admits(&self, key: &(DateTime<Utc>, R::Id)) -> bool {
        !self.has_older
            || self.floor.as_ref().is_none_or(|floor| key >= floor)
            || self.rows.iter().any(|row| row.window_id() == key.1)
    }

    /// Applies a run the stream changed. False when it changed nothing the
    /// window holds.
    pub fn upsert(&mut self, row: R) -> bool
    where
        R: PartialEq,
    {
        let key = row.window_key();
        if !self.admits(&key) {
            return false;
        }
        let rows = Arc::make_mut(&mut self.rows);
        if let Some(held) = rows.iter_mut().find(|held| held.window_id() == key.1) {
            if *held == row {
                return false;
            }
            *held = row;
        } else {
            rows.push(row);
        }
        sort_newest_first(rows);
        if !self.has_older {
            self.floor = rows.last().map(WindowRow::window_key);
        }
        true
    }

    /// Drops a run the stream removed. False when the window did not hold it.
    pub fn remove(&mut self, id: &R::Id) -> bool {
        if !self.rows.iter().any(|row| row.window_id() == *id) {
            return false;
        }
        let rows = Arc::make_mut(&mut self.rows);
        rows.retain(|row| row.window_id() != *id);
        if self.floor.as_ref().is_some_and(|(_, floor)| floor == id) {
            let floor = self.floor.take().expect("checked above");
            self.floor = rows
                .iter()
                .map(WindowRow::window_key)
                .filter(|key| *key >= floor)
                .min();
        }
        true
    }

    /// Extends the range with the page read just older than its floor.
    pub fn extend_older(&mut self, page: Vec<R>, has_older: bool) {
        // The page continues the range, so the range now reaches its oldest
        // run, which may be a run already held on its own.
        let page_floor = page.iter().map(WindowRow::window_key).min();
        self.hold(page);
        self.has_older = has_older;
        self.floor = if has_older {
            page_floor.or(self.floor.take())
        } else {
            self.rows.last().map(WindowRow::window_key)
        };
    }

    /// Holds runs read on their own, outside the contiguous range.
    pub fn hold(&mut self, page: Vec<R>) {
        let rows = Arc::make_mut(&mut self.rows);
        for row in page {
            let id = row.window_id();
            if let Some(held) = rows.iter_mut().find(|held| held.window_id() == id) {
                *held = row;
            } else {
                rows.push(row);
            }
        }
        sort_newest_first(rows);
    }
}

fn sort_newest_first<R: WindowRow>(rows: &mut [R]) {
    rows.sort_by_key(|row| std::cmp::Reverse(row.window_key()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, PartialEq)]
    struct Row(u32, &'static str);

    impl WindowRow for Row {
        type Id = u32;

        fn window_id(&self) -> u32 {
            self.0
        }

        fn window_time(&self) -> DateTime<Utc> {
            DateTime::from_timestamp(i64::from(self.0), 0).unwrap()
        }
    }

    fn numbers<'a>(rows: impl IntoIterator<Item = &'a Row>) -> Vec<u32> {
        rows.into_iter().map(|row| row.0).collect()
    }

    fn id(number: u32) -> u32 {
        number
    }

    #[test]
    fn a_snapshot_opens_a_range_down_to_its_oldest_run() {
        let window = RunWindow::from_snapshot(vec![Row(8, ""), Row(10, ""), Row(9, "")], true);
        assert_eq!(numbers(window.rows()), [10, 9, 8]);
        assert_eq!(window.floor_id(), Some(id(8)));
        assert!(window.has_older());
    }

    #[test]
    fn changes_below_the_floor_are_ignored_and_new_runs_join() {
        let mut window = RunWindow::from_snapshot(vec![Row(9, ""), Row(10, "")], true);
        assert!(!window.upsert(Row(3, "old run changed")));
        assert!(window.upsert(Row(11, "new run")));
        assert!(window.upsert(Row(10, "status changed")));
        assert!(!window.upsert(Row(10, "status changed")));
        assert_eq!(numbers(window.rows()), [11, 10, 9]);
        assert_eq!(window.rows()[1].1, "status changed");
        assert!(!window.remove(&3));
        assert!(window.remove(&11));
        assert_eq!(numbers(window.rows()), [10, 9]);
    }

    #[test]
    fn a_complete_window_takes_every_run() {
        let mut window = RunWindow::from_snapshot(vec![Row(9, "")], false);
        assert!(window.upsert(Row(3, "")));
        assert_eq!(window.floor_id(), Some(id(3)));
        assert_eq!(numbers(window.contiguous()), [9, 3]);
    }

    #[test]
    fn an_older_page_extends_the_range() {
        let mut window = RunWindow::from_snapshot(vec![Row(9, ""), Row(10, "")], true);
        window.extend_older(vec![Row(7, ""), Row(8, "")], true);
        assert_eq!(window.floor_id(), Some(id(7)));
        assert!(window.upsert(Row(7, "changed")));
        window.extend_older(vec![Row(6, "")], false);
        assert!(!window.has_older());
        assert_eq!(numbers(window.contiguous()), [10, 9, 8, 7, 6]);
    }

    #[test]
    fn runs_held_on_their_own_stay_outside_the_range() {
        let mut window = RunWindow::from_snapshot(vec![Row(9, ""), Row(10, "")], true);
        window.hold(vec![Row(2, "anchor"), Row(1, "")]);
        assert_eq!(numbers(window.rows()), [10, 9, 2, 1]);
        assert_eq!(numbers(window.contiguous()), [10, 9]);
        assert_eq!(window.floor_id(), Some(id(9)));
        assert!(window.upsert(Row(2, "anchor changed")));
        assert!(!window.upsert(Row(5, "between")));

        window.extend_older(vec![Row(8, ""), Row(7, "")], true);
        assert_eq!(numbers(window.contiguous()), [10, 9, 8, 7]);
        window.extend_older(vec![Row(6, ""), Row(5, ""), Row(4, ""), Row(3, "")], true);
        // The range now reaches the runs held on their own.
        assert_eq!(window.floor_id(), Some(id(3)));
        window.extend_older(vec![Row(2, "anchor changed")], true);
        assert_eq!(window.floor_id(), Some(id(2)));
    }

    #[test]
    fn a_new_snapshot_keeps_older_runs_held_on_their_own() {
        let mut window = RunWindow::from_snapshot(vec![Row(9, ""), Row(10, "")], true);
        window.extend_older(vec![Row(8, "")], true);
        window.hold(vec![Row(2, "deep link")]);
        window.reset(vec![Row(11, ""), Row(10, "")], true);
        assert_eq!(numbers(window.rows()), [11, 10, 9, 8, 2]);
        assert_eq!(numbers(window.contiguous()), [11, 10]);
        window.reset(vec![Row(11, "")], false);
        assert_eq!(numbers(window.rows()), [11]);
    }

    #[test]
    fn removing_the_floor_moves_it_up() {
        let mut window = RunWindow::from_snapshot(vec![Row(9, ""), Row(10, "")], true);
        window.hold(vec![Row(2, "")]);
        assert!(window.remove(&9));
        assert_eq!(window.floor_id(), Some(id(10)));
        assert_eq!(numbers(window.contiguous()), [10]);
    }
}
