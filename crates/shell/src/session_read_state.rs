//! Per-machine task read watermarks and their session-list marker projection.
//!
//! This mirrors the original renderer store and intentionally lives in the
//! shared UI-state document instead of the task database: reading a result is
//! local UI state, while `Task::updated_at` remains the backend watermark.

use std::collections::BTreeMap;

use backend_protocol::Task;

use crate::session_run_state::{SessionActivity, SessionOutcome};
use serde_json::{Map, Value};

pub const STORAGE_KEY: &str = "session:read-state:v1";

pub type ViewedMap = BTreeMap<String, String>;

fn shared() -> &'static std::sync::Mutex<ViewedMap> {
    static SHARED: std::sync::OnceLock<std::sync::Mutex<ViewedMap>> = std::sync::OnceLock::new();
    SHARED.get_or_init(|| std::sync::Mutex::new(ViewedMap::new()))
}

type Watchers = std::sync::Mutex<Vec<futures::channel::mpsc::UnboundedSender<()>>>;

fn watchers() -> &'static Watchers {
    static WATCHERS: std::sync::OnceLock<Watchers> = std::sync::OnceLock::new();
    WATCHERS.get_or_init(Default::default)
}

/// Yields each time a window publishes newer watermarks, until dropped.
pub fn watch() -> futures::channel::mpsc::UnboundedReceiver<()> {
    let (watcher, published) = futures::channel::mpsc::unbounded();
    watchers()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .push(watcher);
    published
}

/// Native windows share watermarks immediately; the backend write remains
/// debounced. A later response cannot move another window's watermark back.
pub fn publish_shared(value: &Value) {
    let mut changed = false;
    let mut shared = shared().lock().unwrap_or_else(|error| error.into_inner());
    if let Some(values) = value.as_object() {
        for (id, at) in values {
            if let Some(at) = at.as_str() {
                if shared.get(id).is_none_or(|old| old.as_str() < at) {
                    shared.insert(id.clone(), at.into());
                    changed = true;
                }
            }
        }
    }
    drop(shared);
    if changed {
        watchers()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .retain(|watcher| watcher.unbounded_send(()).is_ok());
    }
}

pub fn merge_shared(ui_state: &mut Map<String, Value>) {
    if let Some(value) = ui_state.get(STORAGE_KEY) {
        publish_shared(value);
    }
    let shared = shared()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    if !shared.is_empty() {
        ui_state.insert(
            STORAGE_KEY.into(),
            serde_json::to_value(shared).expect("string map is serializable"),
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskStatusMarker {
    Default,
    CompletedUnread,
    FailedUnread,
    Cleaned,
}

pub fn read(ui_state: &Map<String, Value>) -> ViewedMap {
    ui_state
        .get(STORAGE_KEY)
        .and_then(Value::as_object)
        .map(|viewed| {
            viewed
                .iter()
                .filter_map(|(task_id, at)| Some((task_id.clone(), at.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

pub fn last_viewed_at<'a>(ui_state: &'a Map<String, Value>, task_id: &str) -> Option<&'a str> {
    ui_state
        .get(STORAGE_KEY)?
        .as_object()?
        .get(task_id)?
        .as_str()
}

/// A `quiet` task reads as viewed: an automation's run whose result is not
/// delivered to the inbox (nothing to report, skipped) leaves no unread dot.
pub fn marker(
    task: &Task,
    activity: SessionActivity,
    last_viewed_at: Option<&str>,
    quiet: bool,
) -> TaskStatusMarker {
    marker_for_fields(
        activity,
        task.worktree_deleted,
        task.updated_at,
        last_viewed_at,
        quiet,
    )
}

pub fn has_viewed_since(
    last_viewed_at: Option<&str>,
    updated_at: chrono::DateTime<chrono::Utc>,
) -> bool {
    let Some(last_viewed_at) = last_viewed_at else {
        return false;
    };
    chrono::DateTime::parse_from_rfc3339(last_viewed_at)
        .map(|viewed| viewed.with_timezone(&chrono::Utc) >= updated_at)
        .unwrap_or(false)
}

/// Return the complete next map, or `None` when the monotonic guard rejects a
/// timestamp that would move this task's read watermark backwards.
pub fn mark_viewed(ui_state: &Map<String, Value>, task_id: &str, now: &str) -> Option<ViewedMap> {
    let mut viewed = read(ui_state);
    if viewed
        .get(task_id)
        .is_some_and(|current| current.as_str() >= now)
    {
        return None;
    }
    viewed.insert(task_id.to_string(), now.to_string());
    Some(viewed)
}

fn marker_for_fields(
    activity: SessionActivity,
    worktree_deleted: bool,
    updated_at: chrono::DateTime<chrono::Utc>,
    last_viewed_at: Option<&str>,
    quiet: bool,
) -> TaskStatusMarker {
    let SessionActivity::Idle(outcome) = activity else {
        return TaskStatusMarker::Default;
    };
    if worktree_deleted {
        return TaskStatusMarker::Cleaned;
    }
    if !matches!(outcome, SessionOutcome::Completed | SessionOutcome::Failed)
        || quiet
        || has_viewed_since(last_viewed_at, updated_at)
    {
        return TaskStatusMarker::Default;
    }
    if outcome == SessionOutcome::Failed {
        TaskStatusMarker::FailedUnread
    } else {
        TaskStatusMarker::CompletedUnread
    }
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};

    use super::*;

    fn updated() -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 8, 1, 12, 0, 0).unwrap()
    }

    #[test]
    fn a_quiet_session_reads_as_viewed_but_still_shows_a_reclaimed_worktree() {
        for outcome in [SessionOutcome::Completed, SessionOutcome::Failed] {
            assert_eq!(
                marker_for_fields(SessionActivity::Idle(outcome), false, updated(), None, true),
                TaskStatusMarker::Default
            );
        }
        assert_eq!(
            marker_for_fields(
                SessionActivity::Idle(SessionOutcome::Completed),
                true,
                updated(),
                None,
                true
            ),
            TaskStatusMarker::Cleaned
        );
    }

    #[test]
    fn running_and_nonterminal_tasks_are_never_unread() {
        assert_eq!(
            marker_for_fields(SessionActivity::Running, false, updated(), None, false),
            TaskStatusMarker::Default
        );
        assert_eq!(
            marker_for_fields(
                SessionActivity::Idle(SessionOutcome::New),
                false,
                updated(),
                None,
                false
            ),
            TaskStatusMarker::Default
        );
    }

    #[test]
    fn terminal_markers_clear_at_the_updated_watermark_and_resurface_after_it() {
        assert_eq!(
            marker_for_fields(
                SessionActivity::Idle(SessionOutcome::Completed),
                false,
                updated(),
                None,
                false
            ),
            TaskStatusMarker::CompletedUnread
        );
        assert_eq!(
            marker_for_fields(
                SessionActivity::Idle(SessionOutcome::Failed),
                false,
                updated(),
                None,
                false
            ),
            TaskStatusMarker::FailedUnread
        );
        assert_eq!(
            marker_for_fields(
                SessionActivity::Idle(SessionOutcome::Completed),
                false,
                updated(),
                Some("2026-08-01T12:00:00Z"),
                false
            ),
            TaskStatusMarker::Default
        );
        assert_eq!(
            marker_for_fields(
                SessionActivity::Idle(SessionOutcome::Failed),
                false,
                updated(),
                Some("2026-08-01T11:59:59Z"),
                false
            ),
            TaskStatusMarker::FailedUnread
        );
    }

    #[test]
    fn cleaned_is_structural_and_outranks_terminal_notifications() {
        assert_eq!(
            marker_for_fields(
                SessionActivity::Idle(SessionOutcome::Failed),
                true,
                updated(),
                None,
                false
            ),
            TaskStatusMarker::Cleaned
        );
    }

    #[test]
    fn persisted_map_filters_bad_values_and_never_moves_backwards() {
        let mut state = Map::new();
        state.insert(
            STORAGE_KEY.into(),
            serde_json::json!({"task":"2026-08-01T12:00:00Z","bad":4}),
        );
        assert_eq!(read(&state).len(), 1);
        assert!(mark_viewed(&state, "task", "2026-08-01T11:00:00Z").is_none());
        assert_eq!(
            mark_viewed(&state, "task", "2026-08-01T13:00:00Z").unwrap()["task"],
            "2026-08-01T13:00:00Z"
        );
    }
}

#[cfg(test)]
mod watch_tests {
    use super::*;

    #[test]
    fn newer_watermarks_wake_their_watchers() {
        let mut published = watch();
        publish_shared(&serde_json::json!({ "watched-session": "2999-01-01T00:00:00Z" }));
        assert_eq!(published.try_recv().ok(), Some(()));
    }
}
