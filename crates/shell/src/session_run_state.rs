//! What a session is doing, projected once from everything that knows: the
//! task row, the session's runs (with their stop requests), the live log
//! connection, and a send or stop this window has in flight. The composer,
//! the session list, the inbox, the edge and session rows all read this one
//! projection, so a session never reads as running in one place and idle in
//! another.

use backend_protocol::{Run, RunId, RunStatus, Task, TaskStatus};
use chrono::{DateTime, Utc};
use uuid::Uuid;

/// What a session is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SessionActivity {
    /// The agent waits for the user to answer.
    NeedsInput,
    /// A send is being created or a run executes.
    Running,
    /// A stop was requested; the run stays busy until its process is gone.
    Stopping,
    /// Nothing runs.
    Idle(SessionOutcome),
}

impl SessionActivity {
    /// Something runs or waits on the user.
    pub fn is_busy(self) -> bool {
        !matches!(self, Self::Idle(_))
    }

    pub fn needs_input(self) -> bool {
        self == Self::NeedsInput
    }
}

/// How an idle session's last turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SessionOutcome {
    /// No turn has finished yet, or the task reports a status this client
    /// does not know.
    New,
    Completed,
    Failed,
    Archived,
}

/// A send or stop this window has in flight for a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalSend {
    /// The id the window created the send under.
    pub request_id: Uuid,
    /// The run the backend accepted for it, once it has.
    pub run_id: Option<RunId>,
    /// When the prompt was sent; `None` for a stop of a run this window did
    /// not send.
    pub submitted_at: Option<DateTime<Utc>>,
    /// The window asked to stop it.
    pub stopping: bool,
}

/// Everything that knows what one session is doing.
#[derive(Clone, Copy, Debug, Default)]
pub struct SessionSignals<'a> {
    /// The session's task row; `None` for a new session the backend has not
    /// created yet.
    pub task: Option<&'a Task>,
    /// The session's runs, newest first, once this window's run stream for it
    /// sent its snapshot.
    pub runs: Option<&'a [Run]>,
    /// A run whose live log is still attached: the log protocol has not
    /// finished its turn, even when the run's row already reads terminal.
    pub streaming_run_id: Option<RunId>,
    /// This window's send or stop in flight.
    pub send: Option<LocalSend>,
}

/// A session's activity and what Stop does now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionProjection {
    pub activity: SessionActivity,
    pub cancel: CancelAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelAction {
    None,
    CancelRun(RunId),
    CancelCreate(Uuid),
}

/// Reconciles the signals into one projection:
///
/// - Runs the window has loaded decide: a pending or running run is
///   running, or stopping once a stop was requested. They lose only to a
///   task row newer than every run, which saw a turn the run stream has not
///   delivered yet.
/// - A live log still attached keeps its run running.
/// - A send this window has in flight runs until its run shows terminal (or,
///   without loaded runs, until its task row was updated after the send with
///   no run active).
/// - Without loaded runs the task row decides: in progress, or an attached
///   executor session, is running.
/// - A stop requested here or recorded on the run makes a running session
///   stopping, which wins over a question it was waiting on. Otherwise a
///   question wins over running.
pub fn project_session(signals: &SessionSignals<'_>) -> SessionProjection {
    let task = signals.task;
    let runs = signals.runs.filter(|runs| !runs.is_empty());
    let find_run = |id: RunId| runs.and_then(|runs| runs.iter().find(|run| run.id == id));
    let send = signals.send.filter(|send| !send_settled(send, task, runs));
    let task_running = task.is_some_and(task_reads_running);
    let task_is_newer = task.is_some_and(|task| {
        runs.is_some_and(|runs| runs.iter().all(|run| task.updated_at > run.updated_at))
    });

    // The run Stop targets, whether its record asks it to stop, and the
    // send still in its create window.
    let mut target = None;
    let mut stop_requested = false;
    let mut creating = None;
    let running =
        if let Some(run) = runs.and_then(|runs| runs.iter().find(|run| run_is_active(run))) {
            target = Some(run.id);
            stop_requested = run.stop_requested_at.is_some();
            true
        } else if let Some(run_id) = signals.streaming_run_id {
            target = Some(run_id);
            stop_requested = find_run(run_id).is_some_and(|run| run.stop_requested_at.is_some());
            true
        } else if let Some(send) = send {
            target = send.run_id;
            if send.run_id.is_none() {
                creating = Some(send.request_id);
            }
            true
        } else {
            task_running && (runs.is_none() || task_is_newer)
        };
    let stopping = running && (stop_requested || send.is_some_and(|send| send.stopping));

    let activity = if stopping {
        SessionActivity::Stopping
    } else if task.is_some_and(|task| task.awaiting_input) {
        SessionActivity::NeedsInput
    } else if running {
        SessionActivity::Running
    } else {
        SessionActivity::Idle(idle_outcome(task, runs))
    };
    let cancel = match (stopping, target, creating) {
        (true, _, _) => CancelAction::None,
        (false, Some(run_id), _) => CancelAction::CancelRun(run_id),
        (false, None, Some(request_id)) => CancelAction::CancelCreate(request_id),
        (false, None, None) => CancelAction::None,
    };
    SessionProjection { activity, cancel }
}

/// The activity of a task row alone, for a session this window holds no
/// runs, live log or send for.
pub fn task_activity(task: &Task) -> SessionActivity {
    project_session(&SessionSignals {
        task: Some(task),
        ..SessionSignals::default()
    })
    .activity
}

fn run_is_active(run: &Run) -> bool {
    matches!(run.status, RunStatus::Pending | RunStatus::Running)
}

/// The server keeps a task in progress for its run's whole lifecycle, and
/// names the executor session while one is attached.
fn task_reads_running(task: &Task) -> bool {
    task.status == TaskStatus::InProgress || task.active_session_id.is_some()
}

/// A send is over once its run shows terminal, or, without loaded runs,
/// once its task row was updated after the send with no run active.
fn send_settled(send: &LocalSend, task: Option<&Task>, runs: Option<&[Run]>) -> bool {
    let Some(run_id) = send.run_id else {
        return false;
    };
    match runs {
        Some(runs) => runs
            .iter()
            .any(|run| run.id == run_id && !run_is_active(run)),
        None => match (task, send.submitted_at) {
            (Some(task), Some(submitted_at)) => {
                task.updated_at > submitted_at && !task_reads_running(task)
            }
            _ => false,
        },
    }
}

fn idle_outcome(task: Option<&Task>, runs: Option<&[Run]>) -> SessionOutcome {
    let Some(task) = task else {
        return SessionOutcome::New;
    };
    match &task.status {
        TaskStatus::Completed => SessionOutcome::Completed,
        TaskStatus::Failed => SessionOutcome::Failed,
        TaskStatus::Cancelled => SessionOutcome::Archived,
        // The runs finished a turn the task row does not show yet.
        TaskStatus::InProgress => match runs.and_then(|runs| runs.first()) {
            Some(run) if run.status == RunStatus::Failed => SessionOutcome::Failed,
            Some(_) => SessionOutcome::Completed,
            None => SessionOutcome::New,
        },
        TaskStatus::Pending | TaskStatus::Other(_) => SessionOutcome::New,
    }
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
            stop_requested_at: None,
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

    /// The runs' rows were last written at this second.
    const RUN_WRITTEN: i64 = 1_700_000_000;

    fn task(status: TaskStatus, updated_at: i64) -> Task {
        let timestamp = Utc.timestamp_opt(updated_at, 0).unwrap();
        Task {
            id: backend_protocol::TaskId::from_uuid(Uuid::from_u128(9)),
            slug: None,
            project_id: backend_protocol::ProjectId::from_uuid(Uuid::from_u128(1)),
            parent_task_id: None,
            title: "Session".into(),
            title_pinned: false,
            icon: None,
            archived_at: None,
            description: None,
            status,
            due_at: None,
            branch: None,
            worktree_path: None,
            home_dir: None,
            worktree_deleted: false,
            active_session_id: None,
            awaiting_input: false,
            created_at: timestamp,
            updated_at: timestamp,
            sort_order: 0,
            last_executor: None,
            last_summary: None,
            forked_from_title: None,
            delegated_from_title: None,
            delegated_from_id: None,
            note: None,
            merge_state: None,
            archive_reason: None,
        }
    }

    fn send(request: u128, run_id: Option<RunId>) -> LocalSend {
        LocalSend {
            request_id: Uuid::from_u128(request),
            run_id,
            submitted_at: Some(Utc.timestamp_opt(RUN_WRITTEN, 0).unwrap()),
            stopping: false,
        }
    }

    fn project(signals: SessionSignals<'_>) -> SessionProjection {
        project_session(&signals)
    }

    #[test]
    fn a_task_in_progress_without_an_attached_session_is_running() {
        let in_progress = task(TaskStatus::InProgress, RUN_WRITTEN);
        assert_eq!(task_activity(&in_progress), SessionActivity::Running);
        let mut attached = task(TaskStatus::Completed, RUN_WRITTEN);
        attached.active_session_id = Some(Uuid::from_u128(3));
        assert_eq!(task_activity(&attached), SessionActivity::Running);
    }

    #[test]
    fn idle_tasks_carry_how_their_last_turn_ended() {
        for (status, outcome) in [
            (TaskStatus::Completed, SessionOutcome::Completed),
            (TaskStatus::Failed, SessionOutcome::Failed),
            (TaskStatus::Cancelled, SessionOutcome::Archived),
            (TaskStatus::Pending, SessionOutcome::New),
            (TaskStatus::Other("paused".into()), SessionOutcome::New),
        ] {
            assert_eq!(
                task_activity(&task(status.clone(), RUN_WRITTEN)),
                SessionActivity::Idle(outcome),
                "{status:?}"
            );
        }
    }

    #[test]
    fn a_question_wins_over_running() {
        let mut task = task(TaskStatus::InProgress, RUN_WRITTEN);
        task.awaiting_input = true;
        task.active_session_id = Some(Uuid::from_u128(3));
        assert_eq!(task_activity(&task), SessionActivity::NeedsInput);
        assert!(SessionActivity::NeedsInput.is_busy());
    }

    #[test]
    fn a_run_with_a_stop_request_is_stopping_and_cannot_be_stopped_again() {
        let mut running = run(2, RunStatus::Running);
        running.stop_requested_at = Some(Utc.timestamp_opt(RUN_WRITTEN, 0).unwrap());
        let task = task(TaskStatus::InProgress, RUN_WRITTEN - 10);
        let projection = project(SessionSignals {
            task: Some(&task),
            runs: Some(std::slice::from_ref(&running)),
            ..SessionSignals::default()
        });
        assert_eq!(projection.activity, SessionActivity::Stopping);
        assert_eq!(projection.cancel, CancelAction::None);
        assert!(projection.activity.is_busy());
    }

    #[test]
    fn a_stop_wins_over_the_question_the_run_waits_on() {
        let mut running = run(2, RunStatus::Running);
        running.stop_requested_at = Some(Utc.timestamp_opt(RUN_WRITTEN, 0).unwrap());
        let mut task = task(TaskStatus::InProgress, RUN_WRITTEN - 10);
        task.awaiting_input = true;
        let projection = project(SessionSignals {
            task: Some(&task),
            runs: Some(std::slice::from_ref(&running)),
            ..SessionSignals::default()
        });
        assert_eq!(projection.activity, SessionActivity::Stopping);
    }

    #[test]
    fn a_stop_clicked_here_is_stopping_before_the_run_records_it() {
        let running = run(2, RunStatus::Running);
        let mut stop = send(1, Some(running.id));
        stop.submitted_at = None;
        stop.stopping = true;
        let projection = project(SessionSignals {
            runs: Some(std::slice::from_ref(&running)),
            send: Some(stop),
            ..SessionSignals::default()
        });
        assert_eq!(projection.activity, SessionActivity::Stopping);
        assert_eq!(projection.cancel, CancelAction::None);
    }

    #[test]
    fn loaded_runs_select_the_cancelable_run_and_ignore_terminal_ones() {
        let running = run(2, RunStatus::Running);
        let runs = [running.clone(), run(1, RunStatus::Completed)];
        let projection = project(SessionSignals {
            runs: Some(&runs),
            ..SessionSignals::default()
        });
        assert_eq!(projection.activity, SessionActivity::Running);
        assert_eq!(projection.cancel, CancelAction::CancelRun(running.id));
    }

    #[test]
    fn loaded_runs_beat_a_stale_running_task_row() {
        let mut stale = task(TaskStatus::InProgress, RUN_WRITTEN - 10);
        stale.active_session_id = Some(Uuid::from_u128(3));
        let finished = [run(1, RunStatus::Completed)];
        let projection = project(SessionSignals {
            task: Some(&stale),
            runs: Some(&finished),
            ..SessionSignals::default()
        });
        assert_eq!(
            projection.activity,
            SessionActivity::Idle(SessionOutcome::Completed)
        );
        assert_eq!(projection.cancel, CancelAction::None);

        let failed = [run(1, RunStatus::Failed)];
        assert_eq!(
            project(SessionSignals {
                task: Some(&stale),
                runs: Some(&failed),
                ..SessionSignals::default()
            })
            .activity,
            SessionActivity::Idle(SessionOutcome::Failed)
        );
    }

    #[test]
    fn a_task_row_newer_than_every_run_saw_a_turn_the_runs_have_not_shown() {
        let newer = task(TaskStatus::InProgress, RUN_WRITTEN + 10);
        let finished = [run(1, RunStatus::Completed)];
        assert_eq!(
            project(SessionSignals {
                task: Some(&newer),
                runs: Some(&finished),
                ..SessionSignals::default()
            })
            .activity,
            SessionActivity::Running
        );
        // An empty run list has not seen the session's first run yet.
        assert_eq!(
            project(SessionSignals {
                task: Some(&task(TaskStatus::InProgress, RUN_WRITTEN - 10)),
                runs: Some(&[]),
                ..SessionSignals::default()
            })
            .activity,
            SessionActivity::Running
        );
    }

    #[test]
    fn a_live_log_keeps_a_run_running_through_a_terminal_row() {
        let completed = run(5, RunStatus::Completed);
        let task = task(TaskStatus::Completed, RUN_WRITTEN);
        let projection = project(SessionSignals {
            task: Some(&task),
            runs: Some(std::slice::from_ref(&completed)),
            streaming_run_id: Some(completed.id),
            ..SessionSignals::default()
        });
        assert_eq!(projection.activity, SessionActivity::Running);
        assert_eq!(projection.cancel, CancelAction::CancelRun(completed.id));
    }

    #[test]
    fn stop_targets_the_active_run_over_a_lingering_live_log() {
        let active = run(2, RunStatus::Running);
        let stale = run(1, RunStatus::Completed);
        let runs = [active.clone(), stale.clone()];
        let projection = project(SessionSignals {
            runs: Some(&runs),
            streaming_run_id: Some(stale.id),
            ..SessionSignals::default()
        });
        assert_eq!(projection.cancel, CancelAction::CancelRun(active.id));
    }

    #[test]
    fn a_send_is_running_in_its_create_window_before_any_run_exists() {
        let creating = send(1, None);
        let projection = project(SessionSignals {
            send: Some(creating),
            ..SessionSignals::default()
        });
        assert_eq!(projection.activity, SessionActivity::Running);
        assert_eq!(
            projection.cancel,
            CancelAction::CancelCreate(creating.request_id)
        );

        let mut cancelling = creating;
        cancelling.stopping = true;
        let projection = project(SessionSignals {
            send: Some(cancelling),
            ..SessionSignals::default()
        });
        assert_eq!(projection.activity, SessionActivity::Stopping);
        assert_eq!(projection.cancel, CancelAction::None);
    }

    #[test]
    fn an_accepted_send_runs_until_its_run_shows_terminal() {
        let accepted = run(3, RunStatus::Pending);
        let earlier = [run(1, RunStatus::Completed)];
        // The stream has not shown the accepted run yet.
        let projection = project(SessionSignals {
            runs: Some(&earlier),
            send: Some(send(1, Some(accepted.id))),
            ..SessionSignals::default()
        });
        assert_eq!(projection.activity, SessionActivity::Running);
        assert_eq!(projection.cancel, CancelAction::CancelRun(accepted.id));

        let mut finished = accepted.clone();
        finished.status = RunStatus::Completed;
        let task = task(TaskStatus::Completed, RUN_WRITTEN);
        let projection = project(SessionSignals {
            task: Some(&task),
            runs: Some(std::slice::from_ref(&finished)),
            send: Some(send(1, Some(accepted.id))),
            ..SessionSignals::default()
        });
        assert_eq!(
            projection.activity,
            SessionActivity::Idle(SessionOutcome::Completed)
        );
    }

    #[test]
    fn without_loaded_runs_a_task_updated_after_the_send_settles_it() {
        let run_id = run(3, RunStatus::Running).id;
        let sent = send(1, Some(run_id));
        let unchanged = task(TaskStatus::Completed, RUN_WRITTEN - 10);
        assert_eq!(
            project(SessionSignals {
                task: Some(&unchanged),
                send: Some(sent),
                ..SessionSignals::default()
            })
            .activity,
            SessionActivity::Running
        );
        let settled = task(TaskStatus::Completed, RUN_WRITTEN + 10);
        assert_eq!(
            project(SessionSignals {
                task: Some(&settled),
                send: Some(sent),
                ..SessionSignals::default()
            })
            .activity,
            SessionActivity::Idle(SessionOutcome::Completed)
        );
        let still_running = task(TaskStatus::InProgress, RUN_WRITTEN + 10);
        assert_eq!(
            project(SessionSignals {
                task: Some(&still_running),
                send: Some(sent),
                ..SessionSignals::default()
            })
            .activity,
            SessionActivity::Running
        );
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
