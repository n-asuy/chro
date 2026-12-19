//! Session attention state and stable paging for Inbox (`crates/shell/src/inbox.rs`).
//!
//! `Waiting` sessions (awaiting input) come first ordered oldest-first so the
//! longest-blocked question gets answered first, followed by unread `Completed`
//! and `Failed` results ordered newest-first. Once an item has been shown in an
//! open pager, it stays in the pager until Inbox closes (or the session is
//! deleted) so answering a question or clearing its unread watermark does not
//! yank the card away under the user's finger.
use super::layout::{RunState, StatusMarker};
use crate::services::sessions::{SessionSummary, ARCHIVED_STATUS};
use chrono::{DateTime, Utc};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboxState {
    Waiting,
    Running,
    Completed,
    Failed,
}

impl InboxState {
    pub const fn needs_user(self) -> bool {
        !matches!(self, Self::Running)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Waiting => "Needs your input",
            Self::Running => "Running",
            Self::Completed => "Finished",
            Self::Failed => "Run failed",
        }
    }
}

/// `None` means the session asks for nothing: idle & read, or archived.
/// A `quiet` automation session reads as viewed when idle, while a question it
/// is blocked on still needs the user.
pub fn session_inbox_state(
    session: &SessionSummary,
    last_viewed_at: Option<DateTime<Utc>>,
    quiet: bool,
) -> Option<InboxState> {
    if session.status == ARCHIVED_STATUS {
        return None;
    }
    match RunState::of(session) {
        RunState::NeedsInput => return Some(InboxState::Waiting),
        RunState::Running => return Some(InboxState::Running),
        RunState::Cancelled => return None,
        RunState::Pending | RunState::Completed | RunState::Failed => {}
    }
    match StatusMarker::derive(session, last_viewed_at, quiet) {
        Some(StatusMarker::CompletedUnread) => Some(InboxState::Completed),
        Some(StatusMarker::FailedUnread) => Some(InboxState::Failed),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxItem {
    pub id: String,
    pub state: InboxState,
    pub updated_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PagerIndicator {
    pub dots: bool,
    pub index: usize,
    pub total: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InboxPager {
    pub order: Vec<String>,
    pub cursor: Option<String>,
    pub index: usize,
    pub shown: HashSet<String>,
}

impl InboxPager {
    pub fn sync(&mut self, items: &[InboxItem], existing: &HashSet<String>) {
        let mut sorted_items = items.to_vec();
        sorted_items.sort_by_key(|item| item.created_at);

        let state = |id: &str| sorted_items.iter().find(|s| s.id == id).map(|s| s.state);
        let mut kept: Vec<String> = self
            .order
            .iter()
            .filter(|id| {
                if self.shown.contains(*id) {
                    existing.contains(*id)
                } else {
                    state(id).is_some_and(InboxState::needs_user)
                }
            })
            .cloned()
            .collect();

        let fresh: Vec<&InboxItem> = sorted_items
            .iter()
            .filter(|s| s.state.needs_user() && !kept.contains(&s.id))
            .collect();

        let mut waiting: Vec<&InboxItem> = fresh
            .iter()
            .copied()
            .filter(|s| s.state == InboxState::Waiting)
            .collect();
        waiting.sort_by_key(|s| s.updated_at);

        let mut results: Vec<&InboxItem> = fresh
            .iter()
            .copied()
            .filter(|s| s.state != InboxState::Waiting)
            .collect();
        results.sort_by_key(|row| std::cmp::Reverse(row.updated_at));

        let at = kept
            .iter()
            .rposition(|id| state(id) == Some(InboxState::Waiting))
            .map_or(0, |i| i + 1);
        kept.splice(at..at, waiting.into_iter().map(|s| s.id.clone()));
        kept.extend(results.into_iter().map(|s| s.id.clone()));
        self.order = kept;

        let next = self
            .cursor
            .clone()
            .filter(|id| self.order.contains(id))
            .or_else(|| {
                self.order
                    .get(self.index.min(self.order.len().saturating_sub(1)))
                    .cloned()
            });
        self.set_cursor(next);
    }

    fn set_cursor(&mut self, cursor: Option<String>) {
        self.cursor = cursor.clone();
        self.index = cursor
            .as_deref()
            .and_then(|id| self.order.iter().position(|t| t == id))
            .unwrap_or(0);
        if let Some(id) = cursor {
            self.shown.insert(id);
        }
    }

    pub fn step(&mut self, delta: isize) {
        let index = self
            .index
            .saturating_add_signed(delta)
            .min(self.order.len().saturating_sub(1));
        self.set_cursor(self.order.get(index).cloned());
    }

    pub fn select(&mut self, id: &str) {
        if self.order.iter().any(|item| item == id) {
            self.set_cursor(Some(id.to_owned()));
        }
    }

    pub fn indicator(&self) -> Option<PagerIndicator> {
        (self.order.len() > 1).then_some(PagerIndicator {
            dots: self.order.len() <= 7,
            index: self.index,
            total: self.order.len(),
        })
    }
}

/// How many sessions Inbox holds for the user: those the open pager lists, or
/// else every session that needs the user (`None` when zero).
pub fn unread_count(items: &[InboxItem], pager: Option<&InboxPager>) -> Option<usize> {
    let count = pager.map_or_else(
        || items.iter().filter(|s| s.state.needs_user()).count(),
        |p| p.order.len(),
    );
    (count > 0).then_some(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::sessions::layout::tests::{at, session};

    fn item(id: &str, state: InboxState, updated: i64) -> InboxItem {
        InboxItem {
            id: id.into(),
            state,
            updated_at: DateTime::from_timestamp(updated, 0).unwrap(),
            created_at: DateTime::from_timestamp(updated, 0).unwrap(),
        }
    }

    #[test]
    fn attention_state_respects_read_watermarks_quiet_runs_and_archiving() {
        let mut s = session("s1", "p", "Check", 10);
        assert_eq!(
            session_inbox_state(&s, None, false),
            Some(InboxState::Completed)
        );
        assert_eq!(session_inbox_state(&s, Some(at(5)), false), None);
        assert_eq!(session_inbox_state(&s, None, true), None);

        s.status = "failed".into();
        assert_eq!(
            session_inbox_state(&s, None, false),
            Some(InboxState::Failed)
        );
        assert_eq!(session_inbox_state(&s, None, true), None);

        s.is_running = true;
        assert_eq!(
            session_inbox_state(&s, None, true),
            Some(InboxState::Running)
        );

        s.awaiting_input = true;
        assert_eq!(
            session_inbox_state(&s, None, true),
            Some(InboxState::Waiting)
        );

        s.status = ARCHIVED_STATUS.into();
        assert_eq!(session_inbox_state(&s, None, false), None);
    }

    #[test]
    fn waiting_comes_oldest_first_then_newest_results_and_running_is_excluded() {
        let items = [
            item("c1", InboxState::Completed, 9),
            item("w2", InboxState::Waiting, 11),
            item("c2", InboxState::Completed, 12),
            item("w1", InboxState::Waiting, 8),
            item("r1", InboxState::Running, 13),
        ];
        let existing: HashSet<String> = ["c1", "w2", "c2", "w1", "r1"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let mut pager = InboxPager::default();
        pager.sync(&items, &existing);
        assert_eq!(pager.order, ["w1", "w2", "c2", "c1"]);
        assert_eq!(pager.cursor.as_deref(), Some("w1"));
        assert_eq!(unread_count(&items, None), Some(4));
    }

    #[test]
    fn shown_cards_stay_until_inbox_closes_or_session_is_deleted() {
        let existing: HashSet<String> = ["a", "b"].into_iter().map(str::to_owned).collect();
        let mut pager = InboxPager::default();
        pager.sync(
            &[
                item("a", InboxState::Waiting, 1),
                item("b", InboxState::Completed, 2),
            ],
            &existing,
        );
        pager.step(1);
        assert_eq!(pager.cursor.as_deref(), Some("b"));

        // "a" starts running after answer and "b" is marked read; both stay while open.
        pager.sync(&[item("a", InboxState::Running, 3)], &existing);
        assert_eq!(pager.order, ["a", "b"]);
        assert_eq!(pager.cursor.as_deref(), Some("b"));
        assert_eq!(unread_count(&[], Some(&pager)), Some(2));

        // Deleting "b" lands cursor on remaining neighbour "a".
        let remaining: HashSet<String> = ["a"].into_iter().map(str::to_owned).collect();
        pager.sync(&[], &remaining);
        assert_eq!(pager.order, ["a"]);
        assert_eq!(pager.cursor.as_deref(), Some("a"));
    }

    #[test]
    fn indicator_switches_from_dots_to_counter_at_eight() {
        let mut pager = InboxPager {
            order: (1..=7).map(|n| format!("s{n}")).collect(),
            ..Default::default()
        };
        assert!(pager.indicator().unwrap().dots);
        pager.order.push("s8".into());
        assert!(!pager.indicator().unwrap().dots);
    }
}
