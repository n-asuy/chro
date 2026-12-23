//! What the Inbox lists: sessions waiting for the user, longest-waiting first,
//! then unread results, newest first.
use super::layout::{RunState, StatusMarker};
use crate::services::sessions::{SessionSummary, ARCHIVED_STATUS};
use chrono::{DateTime, Utc};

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
            Self::Waiting => "Needs you",
            Self::Running => "Running",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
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
}

/// The Inbox's two groups.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InboxSections {
    pub waiting: Vec<InboxItem>,
    pub unread: Vec<InboxItem>,
}

impl InboxSections {
    pub fn of(items: Vec<InboxItem>) -> Self {
        let (mut waiting, mut unread): (Vec<_>, Vec<_>) = items
            .into_iter()
            .filter(|item| item.state.needs_user())
            .partition(|item| item.state == InboxState::Waiting);
        waiting.sort_by_key(|item| item.updated_at);
        unread.sort_by_key(|item| std::cmp::Reverse(item.updated_at));
        Self { waiting, unread }
    }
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
        let items = vec![
            item("c1", InboxState::Completed, 9),
            item("w2", InboxState::Waiting, 11),
            item("f2", InboxState::Failed, 12),
            item("w1", InboxState::Waiting, 8),
            item("r1", InboxState::Running, 13),
        ];
        let sections = InboxSections::of(items);
        let ids = |items: &[InboxItem]| -> Vec<String> {
            items.iter().map(|item| item.id.clone()).collect()
        };
        assert_eq!(ids(&sections.waiting), ["w1", "w2"]);
        assert_eq!(ids(&sections.unread), ["f2", "c1"]);
    }
}
