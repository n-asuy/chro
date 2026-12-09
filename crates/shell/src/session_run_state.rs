//! Pure run-state derivation shared by the composer button and prompt queue.
//!
//! The task-runs stream is authoritative after its first snapshot. A local
//! submission only fills the atomic create window before the backend-created
//! run has appeared in that stream.

use backend_protocol::{Run, RunId, RunStatus};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingSubmission {
    pub request_id: Uuid,
    pub run_id: Option<RunId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionRunState {
    pub is_running: bool,
    pub is_in_create_window: bool,
    pub cancel_target_run_id: Option<RunId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelAction {
    None,
    CancelRun(RunId),
    CancelCreate(Uuid),
}

/// Select the run represented by a session route/tab. This mirrors the pinned
/// desktop domain rule: an explicit selection resolves exactly, otherwise the first
/// running run wins, then the server's first run (the stream is newest-first).
pub fn select_target_run_id(task_runs: &[Run], selected_run_id: Option<RunId>) -> Option<RunId> {
    if let Some(selected_run_id) = selected_run_id {
        return task_runs
            .iter()
            .find(|run| run.id == selected_run_id)
            .map(|run| run.id);
    }
    task_runs
        .iter()
        .find(|run| matches!(run.status, RunStatus::Running))
        .or_else(|| task_runs.first())
        .map(|run| run.id)
}

/// Retain a UUID route selection even if its run has disappeared. Resolution
/// against the authoritative snapshot must then return no selected run.
pub fn route_run_id(runs: &[Run], key: &str) -> Option<RunId> {
    runs.iter()
        .find(|run| run.id.to_string() == key || run.slug.as_deref() == Some(key))
        .map(|run| run.id)
        .or_else(|| key.parse().ok())
}

pub fn resolved_run_metadata(runs: &[Run], resolved_run_id: Option<RunId>) -> Option<&Run> {
    resolved_run_id.and_then(|id| runs.iter().find(|run| run.id == id))
}

/// The selected run is authoritative for the composer's cleaned-up notice.
/// The task-level bit is the stream-compatible fallback while run history is
/// still loading or an old selected id no longer exists.
pub fn selected_worktree_cleaned(
    task_runs: &[Run],
    selected_run_id: Option<RunId>,
    task_worktree_deleted: bool,
) -> bool {
    selected_run_id
        .and_then(|run_id| task_runs.iter().find(|run| run.id == run_id))
        .map_or(task_worktree_deleted, |run| run.worktree_deleted)
}

/// The folder a session works in: the worktree of its run, or the project's
/// folder when the run has no worktree of its own or the worktree is gone.
pub fn session_folder<'a>(
    task_runs: &'a [Run],
    selected_run_id: Option<RunId>,
    project_folder: &'a str,
) -> Option<&'a str> {
    select_target_run_id(task_runs, selected_run_id)
        .and_then(|id| task_runs.iter().find(|run| run.id == id))
        .filter(|run| !run.worktree_deleted)
        .and_then(|run| {
            run.container_ref
                .as_deref()
                .or(run.workspace_path.as_deref())
        })
        .or(Some(project_folder))
        .filter(|folder| !folder.is_empty())
}

pub fn derive_session_run_state(
    task_runs: &[Run],
    is_task_runs_loading: bool,
    pending_submission: Option<&PendingSubmission>,
    active_session_hint: bool,
    streaming_run_id: Option<RunId>,
) -> SessionRunState {
    let cancel_target_run_id = task_runs
        .iter()
        .find(|run| matches!(run.status, RunStatus::Running | RunStatus::Pending))
        .map(|run| run.id)
        .or(streaming_run_id);
    let stream_shows_pending_run = pending_submission
        .and_then(|pending| pending.run_id)
        .is_some_and(|run_id| task_runs.iter().any(|run| run.id == run_id));
    let is_in_create_window = pending_submission.is_some() && !stream_shows_pending_run;
    let is_running = if is_task_runs_loading && pending_submission.is_none() {
        active_session_hint
    } else {
        cancel_target_run_id.is_some() || is_in_create_window
    };

    SessionRunState {
        is_running,
        is_in_create_window,
        cancel_target_run_id,
    }
}

pub fn resolve_cancel_action(
    state: SessionRunState,
    pending_submission: Option<&PendingSubmission>,
    is_stopping: bool,
) -> CancelAction {
    if is_stopping {
        return CancelAction::None;
    }
    if let Some(run_id) = state.cancel_target_run_id {
        return CancelAction::CancelRun(run_id);
    }
    if state.is_in_create_window {
        return pending_submission
            .map(|pending| CancelAction::CancelCreate(pending.request_id))
            .unwrap_or(CancelAction::None);
    }
    CancelAction::None
}

/// Preserve actionable server text and localize the transport-only fallback.
pub fn session_error_text(locale: ui_core::i18n::Locale, error: &str) -> String {
    use ui_core::i18n::TranslationKey as T;
    if error == "Project workspace is unavailable" {
        return locale.original_text(T::WorkspaceNotSetError).to_string();
    }
    let error = error
        .trim()
        .strip_prefix("bad request:")
        .unwrap_or(error.trim())
        .trim();
    if let Some(key) = crate::cloud_sessions::message_key(error) {
        return locale.original_text(key).to_string();
    }
    if error.is_empty() {
        format!(
            "{}\n{}",
            locale
                .original_text(T::CommandFailedError)
                .replace("{message}", error),
            locale.original_text(T::ClaudeCliHint)
        )
    } else {
        error.to_string()
    }
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};
    use uuid::Uuid;

    use super::*;

    fn run(id: u128, status: RunStatus) -> Run {
        let timestamp = Utc.timestamp_opt(1_700_000_000, 0).unwrap();
        Run {
            id: RunId::from_uuid(Uuid::from_u128(id)),
            slug: None,
            task_id: backend_protocol::TaskId::from_uuid(Uuid::from_u128(9)),
            execution_mode: backend_protocol::ExecutionMode::Local,
            status,
            run_reason: None,
            executor_action: None,
            executor_action_type: None,
            exit_code: None,
            dropped: false,
            before_head_commit: None,
            after_head_commit: None,
            branch_name: None,
            target_branch: None,
            container_ref: None,
            workspace_path: None,
            executor_label: None,
            resume_session_id: None,
            worktree_deleted: false,
            executor_job_id: None,
            s3_prefix: None,
            logs_uri: None,
            summary_uri: None,
            diffs_prefix: None,
            logs_retrieval_failed: false,
            started_at: None,
            completed_at: None,
            created_at: timestamp,
            updated_at: timestamp,
            failure: None,
        }
    }

    #[test]
    fn a_session_opens_in_its_run_worktree_or_else_its_project_folder() {
        let mut worktree = run(1, RunStatus::Completed);
        worktree.container_ref = Some("/tmp/worktrees/ch-1".into());
        worktree.workspace_path = Some("/tmp/worktrees/ch-1/app".into());
        let runs = vec![worktree.clone()];
        assert_eq!(
            session_folder(&runs, None, "/repo"),
            Some("/tmp/worktrees/ch-1")
        );

        let mut only_workspace = run(2, RunStatus::Completed);
        only_workspace.workspace_path = Some("/repo".into());
        assert_eq!(
            session_folder(&[only_workspace], None, "/repo"),
            Some("/repo")
        );

        let mut cleaned = worktree;
        cleaned.worktree_deleted = true;
        assert_eq!(session_folder(&[cleaned], None, "/repo"), Some("/repo"));

        assert_eq!(session_folder(&[], None, "/repo"), Some("/repo"));
        assert_eq!(session_folder(&[], None, ""), None);
    }

    #[test]
    fn server_message_wins_and_transport_fallback_is_localized() {
        use ui_core::i18n::Locale;
        assert_eq!(
            session_error_text(Locale::En, "bad request: checkpoint is gone"),
            "checkpoint is gone"
        );
        assert!(session_error_text(Locale::Ja, "").contains("claude"));
        assert_eq!(
            session_error_text(Locale::Ja, "checkpoint failed: 400 Bad Request"),
            "checkpoint failed: 400 Bad Request"
        );
        assert!(!session_error_text(Locale::Ja, "").contains("Execution failed"));
    }

    #[test]
    fn create_window_is_running_before_a_real_run_appears() {
        let pending = PendingSubmission {
            request_id: Uuid::from_u128(1),
            run_id: None,
        };
        let state = derive_session_run_state(&[], false, Some(&pending), false, None);
        assert!(state.is_running);
        assert!(state.is_in_create_window);
        assert_eq!(state.cancel_target_run_id, None);
        assert_eq!(
            resolve_cancel_action(state, Some(&pending), false),
            CancelAction::CancelCreate(pending.request_id)
        );
    }

    #[test]
    fn stream_selects_cancelable_run_and_ignores_terminal_runs() {
        let running = run(2, RunStatus::Running);
        let runs = [run(1, RunStatus::Completed), running.clone()];
        let state = derive_session_run_state(&runs, false, None, false, None);
        assert!(state.is_running);
        assert!(!state.is_in_create_window);
        assert_eq!(state.cancel_target_run_id, Some(running.id));
        assert_eq!(
            resolve_cancel_action(state, None, false),
            CancelAction::CancelRun(running.id)
        );
    }

    #[test]
    fn loaded_stream_wins_over_a_stale_active_session_hint() {
        let state =
            derive_session_run_state(&[run(1, RunStatus::Completed)], false, None, true, None);
        assert!(!state.is_running);
        assert_eq!(state.cancel_target_run_id, None);
    }

    #[test]
    fn selected_run_cleanup_state_wins_and_task_flag_is_loading_fallback() {
        let live = run(1, RunStatus::Completed);
        let mut cleaned = run(2, RunStatus::Completed);
        cleaned.worktree_deleted = true;
        let runs = [live.clone(), cleaned.clone()];
        assert!(selected_worktree_cleaned(&runs, Some(cleaned.id), false));
        assert!(!selected_worktree_cleaned(&runs, Some(live.id), true));
        assert!(selected_worktree_cleaned(&runs, None, true));
        assert!(selected_worktree_cleaned(
            &runs,
            Some(RunId::from_uuid(Uuid::from_u128(999))),
            true
        ));
    }

    #[test]
    fn active_session_hint_only_prevents_loading_flicker() {
        assert!(derive_session_run_state(&[], true, None, true, None).is_running);
        assert!(!derive_session_run_state(&[], false, None, true, None).is_running);
    }

    #[test]
    fn run_appearance_hands_create_window_to_stream() {
        let running = run(3, RunStatus::Pending);
        let pending = PendingSubmission {
            request_id: Uuid::from_u128(1),
            run_id: Some(running.id),
        };
        let state = derive_session_run_state(
            std::slice::from_ref(&running),
            false,
            Some(&pending),
            false,
            None,
        );
        assert!(state.is_running);
        assert!(!state.is_in_create_window);
        assert_eq!(state.cancel_target_run_id, Some(running.id));
    }

    #[test]
    fn stopping_makes_cancel_a_no_op() {
        let running = run(4, RunStatus::Running);
        let state = derive_session_run_state(&[running], false, None, false, None);
        assert_eq!(resolve_cancel_action(state, None, true), CancelAction::None);
    }

    #[test]
    fn live_log_socket_keeps_terminal_db_run_cancelable() {
        let completed = run(5, RunStatus::Completed);
        let state = derive_session_run_state(
            std::slice::from_ref(&completed),
            false,
            None,
            false,
            Some(completed.id),
        );
        assert!(state.is_running);
        assert!(!state.is_in_create_window);
        assert_eq!(state.cancel_target_run_id, Some(completed.id));
        assert_eq!(
            resolve_cancel_action(state, None, false),
            CancelAction::CancelRun(completed.id)
        );
    }

    #[test]
    fn automatic_selection_follows_runs_started_outside_the_tab() {
        let old = run(1, RunStatus::Completed);
        assert_eq!(
            select_target_run_id(std::slice::from_ref(&old), None),
            Some(old.id)
        );
        let next = run(2, RunStatus::Running);
        assert_eq!(
            select_target_run_id(&[next.clone(), old.clone()], None),
            Some(next.id)
        );
        assert_eq!(
            select_target_run_id(&[next, old.clone()], Some(old.id)),
            Some(old.id)
        );
    }

    #[test]
    fn stale_uuid_routes_retain_their_explicit_selection() {
        let existing = run(1, RunStatus::Completed);
        let missing = run(2, RunStatus::Completed).id;
        let selection = route_run_id(std::slice::from_ref(&existing), &missing.to_string());
        assert_eq!(selection, Some(missing));
        assert_eq!(select_target_run_id(&[existing], selection), None);
    }

    #[test]
    fn stale_explicit_selection_resolves_to_none() {
        assert_eq!(
            select_target_run_id(
                &[run(1, RunStatus::Running)],
                Some(run(2, RunStatus::Completed).id)
            ),
            None
        );
    }

    #[test]
    fn stale_explicit_selection_has_no_branch_metadata() {
        let runs = [run(1, RunStatus::Completed)];
        let selected = select_target_run_id(&runs, Some(run(2, RunStatus::Completed).id));
        assert!(resolved_run_metadata(&runs, selected).is_none());
        assert_eq!(
            resolved_run_metadata(&runs, Some(runs[0].id)),
            Some(&runs[0])
        );
    }

    #[test]
    fn cancel_prefers_database_active_run_over_lingering_log_stream() {
        let active = run(2, RunStatus::Running);
        let stale = run(1, RunStatus::Completed);
        let state = derive_session_run_state(
            &[active.clone(), stale.clone()],
            false,
            None,
            false,
            Some(stale.id),
        );
        assert_eq!(state.cancel_target_run_id, Some(active.id));
    }

    #[test]
    fn explicit_run_selection_then_running_then_first_matches_original() {
        let completed = run(1, RunStatus::Completed);
        let running = run(2, RunStatus::Running);
        let failed = run(3, RunStatus::Failed);
        let runs = [completed.clone(), running.clone(), failed.clone()];
        assert_eq!(
            select_target_run_id(&runs, Some(failed.id)),
            Some(failed.id)
        );
        assert_eq!(select_target_run_id(&runs, None), Some(running.id));
        assert_eq!(
            select_target_run_id(&[completed.clone(), failed], None),
            Some(completed.id)
        );
        assert_eq!(select_target_run_id(&[], Some(completed.id)), None);
    }
}
