//! Session attention state and stable paging shared by inbox and edge cards.
use crate::session_read_state::{self, TaskStatusMarker};
use crate::session_run_state::{SessionActivity, SessionOutcome};
use backend_protocol::{Task, TaskId, TaskStatus};
use std::collections::{HashMap, HashSet};

pub use crate::session_card::SessionCardStatus as SessionState;

/// Which sessions the inbox collects. By default only those waiting on a
/// decision: a question or approval to answer, or a failed run to retry or
/// drop. Unread results join only when the user opts in; the session list
/// marks them either way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InboxScope {
    #[default]
    Decisions,
    DecisionsAndResults,
}
impl InboxScope {
    pub fn admits(self, state: SessionState) -> bool {
        match state {
            SessionState::Waiting | SessionState::Failed => true,
            SessionState::Completed => self == Self::DecisionsAndResults,
            SessionState::Running => false,
        }
    }
}

/// A session card's status: a stopping session still runs.
pub fn card_state(activity: SessionActivity) -> SessionState {
    match activity {
        SessionActivity::NeedsInput => SessionState::Waiting,
        SessionActivity::Running | SessionActivity::Stopping => SessionState::Running,
        SessionActivity::Idle(SessionOutcome::Failed) => SessionState::Failed,
        SessionActivity::Idle(_) => SessionState::Completed,
    }
}

/// `None` means the session asks for nothing: idle, read or archived. A
/// `quiet` session (an automation run not delivered to the inbox) reads as
/// read, but a question it is blocked on still needs the user.
pub fn session_state(
    task: &Task,
    activity: SessionActivity,
    viewed: Option<&str>,
    quiet: bool,
) -> Option<SessionState> {
    if task.status == TaskStatus::Cancelled || task.archived_at.is_some() {
        return None;
    }
    if activity.is_busy() {
        return Some(card_state(activity));
    }
    match session_read_state::marker(task, activity, viewed, quiet) {
        TaskStatusMarker::CompletedUnread => Some(SessionState::Completed),
        TaskStatusMarker::FailedUnread => Some(SessionState::Failed),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxSession {
    pub id: TaskId,
    pub state: SessionState,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionOrder {
    Indicator,
    Pager,
}

pub fn order_sessions(
    sessions: &mut [InboxSession],
    creation_times: impl Iterator<Item = (TaskId, chrono::DateTime<chrono::Utc>)>,
    order: SessionOrder,
) {
    if order == SessionOrder::Indicator {
        return;
    }
    sort_sessions_by_creation(sessions, creation_times);
}

/// Preserve the backend creation order used to seed inbox paging.
pub fn sort_sessions_by_creation(
    sessions: &mut [InboxSession],
    creation_times: impl Iterator<Item = (TaskId, chrono::DateTime<chrono::Utc>)>,
) {
    if sessions.len() < 2 {
        return;
    }
    // Bound transient storage to the candidates, not every backend task.
    // Keep the first matching backend key, including stable unknown-key ties.
    let mut creation_by_id: HashMap<TaskId, Option<chrono::DateTime<chrono::Utc>>> =
        sessions.iter().map(|session| (session.id, None)).collect();
    let mut remaining = creation_by_id.len();
    for (id, created_at) in creation_times {
        if let Some(slot) = creation_by_id.get_mut(&id).filter(|slot| slot.is_none()) {
            *slot = Some(created_at);
            remaining -= 1;
            if remaining == 0 {
                break;
            }
        }
    }
    sessions.sort_by_key(|session| creation_by_id.get(&session.id).copied().flatten());
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InboxPager {
    pub order: Vec<TaskId>,
    pub cursor: Option<TaskId>,
    pub index: usize,
    pub shown: HashSet<TaskId>,
}
impl InboxPager {
    /// Sessions already shown stay until the inbox closes, whatever their
    /// state becomes; the rest must be in `scope`.
    pub fn sync(
        &mut self,
        sessions: &[InboxSession],
        existing: &HashSet<TaskId>,
        scope: InboxScope,
    ) {
        let state = |id: &TaskId| sessions.iter().find(|s| s.id == *id).map(|s| s.state);
        let mut kept = self
            .order
            .iter()
            .copied()
            .filter(|id| {
                if self.shown.contains(id) {
                    existing.contains(id)
                } else {
                    state(id).is_some_and(|state| scope.admits(state))
                }
            })
            .collect::<Vec<_>>();
        let fresh = sessions
            .iter()
            .filter(|s| scope.admits(s.state) && !kept.contains(&s.id))
            .collect::<Vec<_>>();
        let mut waiting = fresh
            .iter()
            .copied()
            .filter(|s| s.state == SessionState::Waiting)
            .collect::<Vec<_>>();
        waiting.sort_by_key(|s| s.updated_at);
        let mut results = fresh
            .iter()
            .copied()
            .filter(|s| s.state != SessionState::Waiting)
            .collect::<Vec<_>>();
        results.sort_by_key(|row| std::cmp::Reverse(row.updated_at));
        let at = kept
            .iter()
            .rposition(|id| state(id) == Some(SessionState::Waiting))
            .map_or(0, |i| i + 1);
        kept.splice(at..at, waiting.iter().map(|s| s.id));
        kept.extend(results.iter().map(|s| s.id));
        self.order = kept;
        let next = self
            .cursor
            .filter(|id| self.order.contains(id))
            .or_else(|| {
                self.order
                    .get(self.index.min(self.order.len().saturating_sub(1)))
                    .copied()
            });
        self.set_cursor(next);
    }
    fn set_cursor(&mut self, cursor: Option<TaskId>) {
        self.cursor = cursor;
        self.index = cursor
            .and_then(|id| self.order.iter().position(|t| *t == id))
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
        self.set_cursor(self.order.get(index).copied());
    }
    pub fn indicator(&self) -> Option<PagerIndicator> {
        (self.order.len() > 1).then_some(PagerIndicator {
            dots: self.order.len() <= 7,
            index: self.index,
            total: self.order.len(),
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PagerIndicator {
    pub dots: bool,
    pub index: usize,
    pub total: usize,
}

/// How many sessions the inbox holds for the user: those the open pager
/// lists, or else every session in `scope`. `None` when empty.
pub fn unread_count(
    sessions: &[InboxSession],
    pager: Option<&InboxPager>,
    scope: InboxScope,
) -> Option<usize> {
    let count = pager.map_or_else(
        || sessions.iter().filter(|s| scope.admits(s.state)).count(),
        |p| p.order.len(),
    );
    (count > 0).then_some(count)
}

/// Turns a session card shows; the session itself keeps the rest.
pub const CARD_CONVERSATION_TURNS: usize = 2;

/// Older runs extend a transcript view only while it starts at its first
/// loaded entry. A card that already holds its last turns starts later, so
/// loading history there changes nothing it shows.
pub fn view_loads_earlier_history(window_start: usize, unloaded_runs: usize) -> bool {
    window_start == 0 && unloaded_runs > 0
}

/// Everything from the Nth last user message, retaining tool and streaming output.
pub fn conversation_tail_start(entries: &[backend_protocol::DisplayEntry], turns: usize) -> usize {
    entries
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, e)| e.is_user_message())
        .nth(turns.saturating_sub(1))
        .map_or(0, |(i, _)| i)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAction {
    Previous,
    Next,
    Help,
    Uncover,
    Close,
    Blur,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyContext {
    pub editable: bool,
    pub in_panel: bool,
    pub on_page: bool,
    pub covered: bool,
}
pub fn toggle_key(key: &str, primary: bool, shift: bool, alt: bool, composing: bool) -> bool {
    key.eq_ignore_ascii_case("j") && primary && !shift && !alt && !composing
}

pub fn key_action(key: &str, modified: bool, composing: bool, at: KeyContext) -> Option<KeyAction> {
    if modified || composing {
        return None;
    }
    if key.eq_ignore_ascii_case("escape") {
        return if at.editable {
            at.in_panel.then_some(KeyAction::Blur)
        } else {
            Some(if at.covered {
                KeyAction::Uncover
            } else {
                KeyAction::Close
            })
        };
    }
    if at.editable || !(at.in_panel || at.on_page) {
        return None;
    }
    match key.to_ascii_lowercase().as_str() {
        "j" => Some(KeyAction::Previous),
        "k" => Some(KeyAction::Next),
        "?" => Some(KeyAction::Help),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_run_state::task_activity;
    fn id(n: u128) -> TaskId {
        TaskId::from_uuid(uuid::Uuid::from_u128(n))
    }
    fn session(n: u128, state: SessionState, time: i64) -> InboxSession {
        InboxSession {
            id: id(n),
            state,
            updated_at: chrono::DateTime::from_timestamp(time, 0).unwrap(),
        }
    }
    #[test]
    fn indicator_reads_zero_creation_keys_across_resize_updates() {
        use std::cell::Cell;
        const COUNT: usize = 512;
        const UPDATES: usize = 241;
        let creation_times = (1..=COUNT)
            .map(|n| {
                (
                    id(n as u128),
                    chrono::DateTime::from_timestamp(n as i64, 0).unwrap(),
                )
            })
            .collect::<Vec<_>>();
        let source = (1..=COUNT)
            .rev()
            .map(|n| session(n as u128, SessionState::Completed, 1))
            .collect::<Vec<_>>();
        let probes = Cell::new(0usize);
        let mut last = Vec::new();
        for _ in 0..UPDATES {
            let mut sessions = source.clone();
            order_sessions(
                &mut sessions,
                creation_times
                    .iter()
                    .copied()
                    .inspect(|_| probes.set(probes.get() + 1)),
                SessionOrder::Indicator,
            );
            last = sessions;
        }
        eprintln!("indicator creation-key probes: {}", probes.get());
        assert_eq!(
            probes.get(),
            0,
            "An aggregate indicator does not need creation metadata"
        );
        assert_eq!(
            last, source,
            "An aggregate indicator does not need to reorder sessions"
        );
    }

    #[test]
    fn unread_count_preserves_counts_and_pager_membership_in_any_source_order() {
        let sessions = vec![
            session(1, SessionState::Completed, 1),
            session(2, SessionState::Waiting, 1),
            session(3, SessionState::Running, 1),
            session(4, SessionState::Failed, 1),
            session(5, SessionState::Waiting, 1),
            session(6, SessionState::Completed, 1),
        ];
        let cases = [
            (None, Some(5)),
            (
                Some(InboxPager {
                    order: vec![id(1), id(3)],
                    ..InboxPager::default()
                }),
                Some(2),
            ),
            (
                Some(InboxPager {
                    order: vec![id(5), id(99)],
                    ..InboxPager::default()
                }),
                Some(2),
            ),
            (Some(InboxPager::default()), None),
        ];
        for (pager, expected) in cases {
            let mut rows = sessions.clone();
            for _ in 0..rows.len() {
                rows.rotate_left(1);
                assert_eq!(
                    unread_count(&rows, pager.as_ref(), InboxScope::DecisionsAndResults),
                    expected
                );
                rows.reverse();
                assert_eq!(
                    unread_count(&rows, pager.as_ref(), InboxScope::DecisionsAndResults),
                    expected
                );
            }
        }
    }

    #[test]
    fn creation_order_matches_first_backend_key_and_stable_missing_ties() {
        let time = |n| chrono::DateTime::from_timestamp(n, 0).unwrap();
        let creation_times = [
            (id(1), time(20)),
            (id(2), time(10)),
            (id(3), time(10)),
            (id(4), time(10)),
            (id(1), time(0)),
        ];
        let mut sessions = [4, 1, 5, 2, 3, 6].map(|n| session(n, SessionState::Completed, 1));
        let mut reference = sessions.clone();
        reference.sort_by_key(|session| {
            creation_times
                .iter()
                .find(|(id, _)| *id == session.id)
                .map(|(_, created)| *created)
        });
        sort_sessions_by_creation(&mut sessions, creation_times.into_iter());
        assert_eq!(sessions, reference);
        assert_eq!(sessions.map(|s| s.id), [5, 6, 4, 2, 3, 1].map(id));
    }

    #[test]
    fn creation_order_reads_backend_keys_at_most_once_per_resize_update() {
        use std::cell::Cell;
        const COUNT: usize = 512;
        const UPDATES: usize = 241;
        let creation_times = (1..=COUNT)
            .map(|n| {
                (
                    id(n as u128),
                    chrono::DateTime::from_timestamp(n as i64, 0).unwrap(),
                )
            })
            .collect::<Vec<_>>();
        let probes = Cell::new(0usize);
        for _ in 0..UPDATES {
            let mut sessions = (1..=COUNT)
                .rev()
                .map(|n| session(n as u128, SessionState::Completed, 1))
                .collect::<Vec<_>>();
            sort_sessions_by_creation(
                &mut sessions,
                creation_times
                    .iter()
                    .copied()
                    .inspect(|_| probes.set(probes.get() + 1)),
            );
            assert_eq!(sessions.first().unwrap().id, id(1));
            assert_eq!(sessions.last().unwrap().id, id(COUNT as u128));
        }
        eprintln!("creation-order backend probes: {}", probes.get());
        assert!(
            probes.get() <= COUNT * UPDATES,
            "Creation-order sorting must not scan all backend tasks for each comparison: {} probes",
            probes.get()
        );
    }

    #[test]
    fn creation_order_does_not_read_backend_keys_for_zero_or_one_session() {
        for count in 0..=1 {
            let mut sessions = (1..=count)
                .map(|n| session(n, SessionState::Completed, 1))
                .collect::<Vec<_>>();
            sort_sessions_by_creation(
                &mut sessions,
                std::iter::once_with(|| {
                    panic!("No creation keys are needed without a pair to sort")
                }),
            );
        }
    }

    #[test]
    fn toggle_shortcut_preserves_marked_text_and_modified_chords() {
        assert!(toggle_key("j", true, false, false, false));
        assert!(!toggle_key("j", true, false, false, true));
        assert!(!toggle_key("j", true, true, false, false));
        assert!(!toggle_key("j", true, false, true, false));
        assert!(!toggle_key("j", false, false, false, false));
    }
    #[test]
    fn tied_result_timestamps_preserve_the_source_order() {
        let mut p = InboxPager::default();
        p.sync(
            &[
                session(1, SessionState::Completed, 1),
                session(2, SessionState::Completed, 1),
            ],
            &[id(1), id(2)].into_iter().collect(),
            InboxScope::DecisionsAndResults,
        );
        assert_eq!(p.order, vec![id(1), id(2)]);
    }
    #[test]
    fn conversation_tail_keeps_whole_last_two_turns_and_setup_when_short() {
        let run = backend_protocol::RunId::from_uuid(uuid::Uuid::from_u128(8));
        let entries = backend_protocol::display_entries_from_log_document(
            run,
            &[
                serde_json::json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"user_message"},"content":"u1"}}),
                serde_json::json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"assistant_message"},"content":"a1"}}),
                serde_json::json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"user_message"},"content":"u2"}}),
                serde_json::json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"assistant_message"},"content":"a2"}}),
                serde_json::json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"user_message"},"content":"u3"}}),
            ],
        );
        assert_eq!(conversation_tail_start(&entries, 2), 2);
        assert_eq!(conversation_tail_start(&entries, 4), 0);
        assert_eq!(conversation_tail_start(&entries[1..2], 1), 0);
    }
    #[test]
    fn earlier_history_extends_a_view_only_while_it_starts_at_the_first_entry() {
        // A card that already holds its last turns starts past the first
        // entry; older runs would land outside it, so it must not page them.
        assert!(!view_loads_earlier_history(2, 40));
        // A card still short of its turns, and every full transcript, start
        // at the first entry and page while runs remain unloaded.
        assert!(view_loads_earlier_history(0, 40));
        assert!(!view_loads_earlier_history(0, 0));
    }
    #[test]
    fn attention_state_respects_read_watermarks_and_archiving() {
        let mut task:Task=serde_json::from_value(serde_json::json!({
            "id":id(1),"project_id":backend_protocol::ProjectId::from_uuid(uuid::Uuid::from_u128(2)),
            "title":"Session","status":"completed","worktree_deleted":false,
            "awaiting_input":false,"created_at":"2026-11-17T09:00:00Z","updated_at":"2026-11-17T10:00:00Z","sort_order":0
        })).unwrap();
        assert_eq!(
            session_state(&task, task_activity(&task), None, false),
            Some(SessionState::Completed)
        );
        assert_eq!(
            session_state(
                &task,
                task_activity(&task),
                Some("2026-11-17T10:00:01Z"),
                false
            ),
            None
        );
        task.status = TaskStatus::Failed;
        assert_eq!(
            session_state(&task, task_activity(&task), None, false),
            Some(SessionState::Failed)
        );
        task.active_session_id = Some(uuid::Uuid::from_u128(3));
        assert_eq!(
            session_state(&task, task_activity(&task), None, false),
            Some(SessionState::Running)
        );
        task.awaiting_input = true;
        assert_eq!(
            session_state(&task, task_activity(&task), None, false),
            Some(SessionState::Waiting)
        );
        task.status = TaskStatus::Cancelled;
        assert_eq!(
            session_state(&task, task_activity(&task), None, false),
            None
        );
    }
    #[test]
    fn a_quiet_session_stays_out_unless_it_asks_or_runs() {
        let mut task: Task = serde_json::from_value(serde_json::json!({
            "id":id(1),"project_id":backend_protocol::ProjectId::from_uuid(uuid::Uuid::from_u128(2)),
            "title":"Session","status":"completed","worktree_deleted":false,
            "awaiting_input":false,"created_at":"2026-11-17T09:00:00Z","updated_at":"2026-11-17T10:00:00Z","sort_order":0
        })).unwrap();
        assert_eq!(session_state(&task, task_activity(&task), None, true), None);
        task.status = TaskStatus::Failed;
        assert_eq!(session_state(&task, task_activity(&task), None, true), None);
        task.active_session_id = Some(uuid::Uuid::from_u128(3));
        assert_eq!(
            session_state(&task, task_activity(&task), None, true),
            Some(SessionState::Running)
        );
        task.awaiting_input = true;
        assert_eq!(
            session_state(&task, task_activity(&task), None, true),
            Some(SessionState::Waiting)
        );
    }
    #[test]
    fn the_default_scope_admits_decisions_only() {
        let scope = InboxScope::default();
        assert_eq!(scope, InboxScope::Decisions);
        assert!(scope.admits(SessionState::Waiting));
        assert!(scope.admits(SessionState::Failed));
        assert!(!scope.admits(SessionState::Completed));
        assert!(!scope.admits(SessionState::Running));
        let results = InboxScope::DecisionsAndResults;
        assert!(results.admits(SessionState::Completed));
        assert!(!results.admits(SessionState::Running));
    }
    #[test]
    fn a_decisions_inbox_leaves_unread_results_out_of_pages_and_count() {
        let sessions = [
            session(1, SessionState::Completed, 9),
            session(2, SessionState::Waiting, 11),
            session(3, SessionState::Failed, 12),
            session(4, SessionState::Running, 13),
        ];
        let mut p = InboxPager::default();
        p.sync(&sessions, &(1..=4).map(id).collect(), InboxScope::Decisions);
        assert_eq!(p.order, vec![id(2), id(3)]);
        assert_eq!(
            unread_count(&sessions, None, InboxScope::Decisions),
            Some(2)
        );
        assert_eq!(
            unread_count(&sessions[..1], None, InboxScope::Decisions),
            None
        );
    }
    #[test]
    fn an_answered_question_that_completes_stays_until_close() {
        let mut p = InboxPager::default();
        let existing = [id(1)].into_iter().collect();
        p.sync(
            &[session(1, SessionState::Waiting, 1)],
            &existing,
            InboxScope::Decisions,
        );
        p.sync(
            &[session(1, SessionState::Completed, 2)],
            &existing,
            InboxScope::Decisions,
        );
        assert_eq!(p.order, vec![id(1)]);
        let mut reopened = InboxPager::default();
        reopened.sync(
            &[session(1, SessionState::Completed, 2)],
            &existing,
            InboxScope::Decisions,
        );
        assert!(reopened.order.is_empty());
    }
    #[test]
    fn waiting_first_then_newest_results_running_excluded() {
        let sessions = [
            session(1, SessionState::Completed, 9),
            session(2, SessionState::Waiting, 11),
            session(3, SessionState::Completed, 12),
            session(4, SessionState::Waiting, 8),
            session(5, SessionState::Running, 13),
        ];
        let mut p = InboxPager::default();
        p.sync(
            &sessions,
            &(1..=5).map(id).collect(),
            InboxScope::DecisionsAndResults,
        );
        assert_eq!(p.order, vec![id(4), id(2), id(3), id(1)]);
        assert_eq!(p.cursor, Some(id(4)));
    }
    #[test]
    fn read_results_and_answered_questions_stay_until_close() {
        let mut p = InboxPager::default();
        let existing = [id(1), id(2)].into_iter().collect();
        p.sync(
            &[
                session(1, SessionState::Waiting, 1),
                session(2, SessionState::Completed, 2),
            ],
            &existing,
            InboxScope::DecisionsAndResults,
        );
        p.step(1);
        p.sync(
            &[session(1, SessionState::Running, 3)],
            &existing,
            InboxScope::DecisionsAndResults,
        );
        assert_eq!(p.order, vec![id(1), id(2)]);
        assert_eq!(p.cursor, Some(id(2)));
        let mut reopened = InboxPager::default();
        reopened.sync(&[], &existing, InboxScope::DecisionsAndResults);
        assert!(reopened.order.is_empty());
    }
    #[test]
    fn arrivals_preserve_cursor_and_deleted_items_land_on_neighbour() {
        let mut p = InboxPager::default();
        let existing = (1..=4).map(id).collect();
        p.sync(
            &[
                session(1, SessionState::Waiting, 1),
                session(2, SessionState::Completed, 2),
            ],
            &existing,
            InboxScope::DecisionsAndResults,
        );
        p.step(1);
        p.sync(
            &[
                session(1, SessionState::Waiting, 1),
                session(2, SessionState::Completed, 2),
                session(3, SessionState::Waiting, 0),
                session(4, SessionState::Failed, 3),
            ],
            &existing,
            InboxScope::DecisionsAndResults,
        );
        assert_eq!(p.order, vec![id(1), id(3), id(2), id(4)]);
        assert_eq!(p.cursor, Some(id(2)));
        p.sync(
            &[],
            &[id(1)].into_iter().collect(),
            InboxScope::DecisionsAndResults,
        );
        assert_eq!(p.order, vec![id(1)]);
        assert_eq!(p.cursor, Some(id(1)));
    }
    #[test]
    fn steps_stop_at_ends_and_indicator_switches_at_eight() {
        let mut p = InboxPager::default();
        p.sync(
            &[session(1, SessionState::Completed, 1)],
            &[id(1)].into_iter().collect(),
            InboxScope::DecisionsAndResults,
        );
        p.step(-1);
        p.step(1);
        assert_eq!(p.cursor, Some(id(1)));
        assert!(p.indicator().is_none());
        p.order = (1..=7).map(id).collect();
        assert!(p.indicator().unwrap().dots);
        p.order.push(id(8));
        assert!(!p.indicator().unwrap().dots);
    }
    #[test]
    fn unread_count_counts_open_pager_even_after_read() {
        let sessions = [
            session(1, SessionState::Completed, 1),
            session(2, SessionState::Running, 2),
            session(3, SessionState::Failed, 3),
        ];
        assert_eq!(
            unread_count(&sessions, None, InboxScope::DecisionsAndResults),
            Some(2)
        );
        assert_eq!(
            unread_count(&sessions[1..2], None, InboxScope::DecisionsAndResults),
            None
        );
        let p = InboxPager {
            order: vec![id(1)],
            ..Default::default()
        };
        assert_eq!(
            unread_count(&sessions, Some(&p), InboxScope::DecisionsAndResults),
            Some(1)
        );
    }
    #[test]
    fn keys_preserve_fields_other_surfaces_modifiers_and_ime() {
        let at = KeyContext {
            in_panel: true,
            ..Default::default()
        };
        assert_eq!(key_action("j", false, false, at), Some(KeyAction::Previous));
        assert_eq!(key_action("K", false, false, at), Some(KeyAction::Next));
        assert_eq!(key_action("?", false, false, at), Some(KeyAction::Help));
        assert_eq!(
            key_action("escape", false, false, at),
            Some(KeyAction::Close)
        );
        assert_eq!(
            key_action(
                "escape",
                false,
                false,
                KeyContext {
                    covered: true,
                    ..at
                }
            ),
            Some(KeyAction::Uncover)
        );
        assert_eq!(
            key_action(
                "escape",
                false,
                false,
                KeyContext {
                    editable: true,
                    ..at
                }
            ),
            Some(KeyAction::Blur)
        );
        assert_eq!(
            key_action(
                "j",
                false,
                false,
                KeyContext {
                    editable: true,
                    ..at
                }
            ),
            None
        );
        assert_eq!(key_action("k", false, false, KeyContext::default()), None);
        assert_eq!(
            key_action(
                "k",
                false,
                false,
                KeyContext {
                    on_page: true,
                    ..Default::default()
                }
            ),
            Some(KeyAction::Next)
        );
        assert_eq!(key_action("j", true, false, at), None);
        assert_eq!(key_action("escape", false, true, at), None);
        assert_eq!(
            key_action(
                "escape",
                false,
                false,
                KeyContext {
                    editable: true,
                    ..Default::default()
                }
            ),
            None
        );
    }
}
