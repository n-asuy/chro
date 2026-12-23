//! Scheduled automations against a real runtime: which occurrences are
//! skipped, how a run that cannot start is recorded, and how a finished turn's
//! last reply decides whether the run reaches the inbox.

use chrono::{Duration, Utc};
use db::models::{
    Automation, AutomationNotify, AutomationOutcome, AutomationRun, AutomationTrigger, CloudTurn,
    CloudTurnOutcome, ProjectRecord, TaskRecord, TaskRun,
};
use local_runtime::automations::{AutomationService, CreateAutomation, Schedule, UpdateAutomation};
use local_runtime::LocalRuntime;
use log_types::LogEntry;
use uuid::Uuid;

/// A runtime on its own database. The background scheduler is off unless
/// started, so the tests drive `tick` themselves. The returned guard keeps
/// the process environment this runtime was configured with.
async fn runtime(temp: &tempfile::TempDir) -> (super::support::Environment, LocalRuntime) {
    let environment = super::support::environment().await;
    super::support::configure(temp);
    (environment, super::support::bootstrap_runtime(temp).await)
}

async fn project(runtime: &LocalRuntime, dir: &std::path::Path) -> ProjectRecord {
    std::fs::create_dir_all(dir).unwrap();
    ProjectRecord::ensure_with_name_hint(runtime.db().pool(), &dir.to_string_lossy(), None)
        .await
        .unwrap()
        .project
}

/// An enabled daily automation whose occurrence was due `late` ago.
async fn due_automation(
    runtime: &LocalRuntime,
    project: &ProjectRecord,
    late: Duration,
    precheck: Option<&str>,
) -> Automation {
    let now = Utc::now();
    let automation = Automation {
        id: Uuid::new_v4(),
        project_id: project.id,
        name: "deps".into(),
        prompt: "check the deps".into(),
        rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0".into(),
        dtstart: now - Duration::days(30),
        timezone: "Asia/Tokyo".into(),
        executor_profile: None,
        use_worktree: false,
        reuse_session: true,
        session_id: None,
        precheck_command: precheck.map(str::to_string),
        precheck_timeout_secs: 10,
        notify: AutomationNotify::Reported,
        missed_run_grace_minutes: 720,
        enabled: true,
        completed: false,
        next_run_at: Some(now - late),
        created_at: now,
        updated_at: now,
    };
    automation.insert(runtime.db().pool()).await.unwrap();
    automation
}

async fn runs(runtime: &LocalRuntime, automation: &Automation) -> Vec<AutomationRun> {
    AutomationRun::list_by_automation(runtime.db().pool(), automation.id, 10)
        .await
        .unwrap()
}

#[cfg(unix)]
mod reuse {
    use super::*;
    use db::models::{AgentProfile, TaskSession};
    use server_contract::{BaseCodingAgent, ExecutorProfileId};

    /// A scheduled occurrence after a manual Claude turn with a usable resume id.
    async fn fire(
        runtime: &LocalRuntime,
        dir: &std::path::Path,
        profile: Option<&str>,
    ) -> AutomationRun {
        std::env::set_var("CLAUDE_BIN", "/usr/bin/true");
        let project = project(runtime, dir).await;
        let pool = runtime.db().pool();
        let task = TaskRecord::new(project.id, "deps", None);
        task.insert(pool).await.unwrap();
        let mut previous = TaskRun::new_local(task.id, Some("follow-up".into()));
        previous.status = db::types::RunStatus::Completed;
        previous.container_ref = Some(project.git_repo_path.clone());
        previous.executor = Some(ExecutorProfileId {
            model: Some("fable".into()),
            ..ExecutorProfileId::new(BaseCodingAgent::ClaudeCode)
        });
        previous.insert(pool).await.unwrap();
        let agent = AgentProfile::ensure_default_desktop_profile(pool)
            .await
            .unwrap();
        let mut session = TaskSession::new(task.id, agent, None);
        session.task_run_id = Some(previous.id);
        session.external_session_id = Some("claude-session".into());
        session.insert(pool).await.unwrap();

        let mut automation = due_automation(runtime, &project, Duration::minutes(1), None).await;
        automation.executor_profile = profile.map(str::to_owned);
        automation.save(pool).await.unwrap();
        Automation::bind_session(pool, automation.id, task.id)
            .await
            .unwrap();
        AutomationService::new(runtime)
            .tick(Utc::now())
            .await
            .unwrap();
        let run = runs(runtime, &automation).await.remove(0);
        assert_eq!(run.trigger, AutomationTrigger::Schedule);
        assert_eq!(
            Automation::get(pool, automation.id)
                .await
                .unwrap()
                .session_id,
            Some(task.id)
        );
        run
    }

    #[tokio::test]
    async fn a_different_agent_fails_without_starting_a_turn() {
        let temp = tempfile::tempdir().unwrap();
        let (_environment, runtime) = runtime(&temp).await;
        let run = fire(
            &runtime,
            &temp.path().join("repo"),
            Some(r#"{"executor":"ANTIGRAVITY","model":"gemini-4-carbon-high"}"#),
        )
        .await;
        assert_eq!(run.outcome, AutomationOutcome::Failed);
        assert!(run.task_run_id.is_none());
        assert_eq!(
            TaskRun::list_all(runtime.db().pool()).await.unwrap().len(),
            1
        );
        let detail = run.detail.unwrap();
        assert!(
            detail.contains("CLAUDE_CODE") && detail.contains("ANTIGRAVITY"),
            "{detail}"
        );
    }

    async fn assert_follow_up(profile: Option<&str>, model: &str) {
        let temp = tempfile::tempdir().unwrap();
        let (_environment, runtime) = runtime(&temp).await;
        let run = fire(&runtime, &temp.path().join("repo"), profile).await;
        let turn = TaskRun::get(runtime.db().pool(), run.task_run_id.unwrap())
            .await
            .unwrap();
        assert_eq!(turn.resume_session_id.as_deref(), Some("claude-session"));
        let executor = turn.executor.unwrap();
        assert_eq!(executor.executor, BaseCodingAgent::ClaudeCode);
        assert_eq!(executor.model.as_deref(), Some(model));
    }

    #[tokio::test]
    async fn the_same_agent_uses_the_automation_model() {
        assert_follow_up(
            Some(r#"{"executor":"CLAUDE_CODE","model":"sonnet"}"#),
            "sonnet",
        )
        .await;
    }

    #[tokio::test]
    async fn no_profile_keeps_the_previous_model() {
        assert_follow_up(None, "fable").await;
    }
}

#[tokio::test]
async fn occurrences_that_should_not_run_are_recorded_as_skips() {
    let temp = tempfile::tempdir().unwrap();
    let (_environment, runtime) = runtime(&temp).await;
    let project = project(&runtime, &temp.path().join("repo")).await;
    let service = AutomationService::new(&runtime);
    let pool = runtime.db().pool();

    // Due a day ago, past the 12-hour grace: skipped, and rescheduled ahead.
    let missed = due_automation(&runtime, &project, Duration::hours(24), None).await;
    // Its precheck fails: skipped with the command's output.
    let checked = due_automation(
        &runtime,
        &project,
        Duration::minutes(1),
        Some("echo unchanged; exit 1"),
    )
    .await;
    // Its previous run is still in flight: skipped.
    let busy = due_automation(&runtime, &project, Duration::minutes(1), None).await;
    AutomationRun::new(
        busy.id,
        Utc::now(),
        AutomationTrigger::Schedule,
        AutomationOutcome::Running,
    )
    .insert(pool)
    .await
    .unwrap();

    service.tick(Utc::now()).await.unwrap();

    let missed_runs = runs(&runtime, &missed).await;
    assert_eq!(missed_runs[0].outcome, AutomationOutcome::SkippedMissed);
    let rescheduled = Automation::get(pool, missed.id).await.unwrap();
    assert!(
        rescheduled.next_run_at.unwrap() > Utc::now(),
        "the next run is in the future"
    );

    let checked_runs = runs(&runtime, &checked).await;
    assert_eq!(checked_runs[0].outcome, AutomationOutcome::SkippedPrecheck);
    assert!(checked_runs[0]
        .detail
        .as_deref()
        .unwrap()
        .contains("unchanged"));

    assert_eq!(
        runs(&runtime, &busy).await[0].outcome,
        AutomationOutcome::SkippedOverlap
    );

    // A second tick finds nothing due: each occurrence was taken once.
    service.tick(Utc::now()).await.unwrap();
    assert_eq!(runs(&runtime, &missed).await.len(), 1);
    assert_eq!(runs(&runtime, &checked).await.len(), 1);
}

#[tokio::test]
async fn a_run_that_cannot_start_fails_with_its_reason_and_keeps_its_session() {
    let temp = tempfile::tempdir().unwrap();
    let (_environment, runtime) = runtime(&temp).await;
    // The project folder is gone, so no agent can start in this test.
    let project = project(&runtime, &temp.path().join("repo")).await;
    std::fs::remove_dir_all(temp.path().join("repo")).unwrap();
    let automation = due_automation(&runtime, &project, Duration::minutes(1), None).await;

    AutomationService::new(&runtime)
        .tick(Utc::now())
        .await
        .unwrap();

    let run = &runs(&runtime, &automation).await[0];
    assert_eq!(run.outcome, AutomationOutcome::Failed);
    assert!(run.detail.is_some());
    let saved = Automation::get(runtime.db().pool(), automation.id)
        .await
        .unwrap();
    assert!(
        saved.session_id.is_some(),
        "the automation keeps the session it made"
    );
}

async fn finished_turn(runtime: &LocalRuntime, session: &TaskRecord, reply: &str) -> TaskRun {
    let pool = runtime.db().pool();
    let turn = TaskRun::new_local(session.id, None);
    turn.insert(pool).await.unwrap();
    // What the agent printed, as the run log stores it; the replay
    // normalizes it the way the app shows it (a run without an executor label
    // reads as Claude Code's stream-json).
    let line = serde_json::json!({
        "type": "assistant",
        "message": {"role": "assistant", "content": [{"type": "text", "text": reply}]},
    });
    runtime
        .append_logs(turn.id, &[LogEntry::Stdout(format!("{line}\n"))])
        .await
        .unwrap();
    sqlx::query("UPDATE task_runs SET status = 'completed' WHERE id = ?")
        .bind(turn.id)
        .execute(pool)
        .await
        .unwrap();
    turn
}

#[tokio::test]
async fn the_last_reply_decides_whether_a_run_reaches_the_inbox() {
    let temp = tempfile::tempdir().unwrap();
    let (_environment, runtime) = runtime(&temp).await;
    let project = project(&runtime, &temp.path().join("repo")).await;
    let pool = runtime.db().pool();
    let service = AutomationService::new(&runtime);

    let view = service
        .create(CreateAutomation {
            project_id: project.id,
            prompt: "check the deps".into(),
            schedule: Schedule::Daily {
                time: "09:00".into(),
            },
            timezone: "Asia/Tokyo".into(),
            name: None,
            executor_profile: None,
            use_worktree: Some(false),
            reuse_session: None,
            session_id: None,
            precheck_command: None,
            precheck_timeout_secs: None,
            notify: None,
            missed_run_grace_minutes: None,
            enabled: None,
        })
        .await
        .unwrap();
    assert!(view.next_run_at.unwrap() > Utc::now());

    for (reply, expected) in [
        ("`NO_REPORT`", AutomationOutcome::NoReport),
        (
            "tokio 1.48.1 has a security fix",
            AutomationOutcome::Reported,
        ),
    ] {
        let session = TaskRecord::new(project.id, "deps", None);
        session.insert(pool).await.unwrap();
        let turn = finished_turn(&runtime, &session, reply).await;
        let mut run = AutomationRun::new(
            view.id,
            Utc::now(),
            AutomationTrigger::Schedule,
            AutomationOutcome::Running,
        );
        run.session_id = Some(session.id);
        run.task_run_id = Some(turn.id);
        run.insert(pool).await.unwrap();

        service.settle_run(turn.id).await.unwrap();
        let settled = AutomationRun::find_by_task_run(pool, turn.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(settled.outcome, expected, "{reply}");

        let list = service.list().await.unwrap();
        let quiet = list.quiet_session_ids.contains(&session.id);
        assert_eq!(quiet, expected == AutomationOutcome::NoReport, "{reply}");
        let automation = list.automations.iter().find(|a| a.id == view.id).unwrap();
        assert_eq!(
            automation.unread,
            expected == AutomationOutcome::Reported,
            "{reply}"
        );
    }

    let read = service.mark_read(view.id).await.unwrap();
    assert!(!read.unread);
    service.delete(view.id).await.unwrap();
    assert!(service.list().await.unwrap().automations.is_empty());
}

/// A cloud turn whose result was kept aside reaches the inbox even when the
/// agent had nothing to report: the session takes no turn until someone
/// chooses what to do with the result.
#[tokio::test]
async fn a_cloud_result_waiting_for_a_choice_is_never_a_quiet_run() {
    let temp = tempfile::tempdir().unwrap();
    let (_environment, runtime) = runtime(&temp).await;
    let project = project(&runtime, &temp.path().join("repo")).await;
    let pool = runtime.db().pool();
    let service = AutomationService::new(&runtime);
    let automation = due_automation(&runtime, &project, Duration::minutes(1), None).await;
    let session = TaskRecord::new(project.id, "deps", None);
    session.insert(pool).await.unwrap();
    let turn = finished_turn(&runtime, &session, "`NO_REPORT`").await;
    CloudTurn::start(pool, turn.id, session.id, "start")
        .await
        .unwrap();
    CloudTurn::finish(pool, turn.id, Some("result"), CloudTurnOutcome::Diverged)
        .await
        .unwrap();
    insert_run(
        &runtime,
        &automation,
        AutomationOutcome::Running,
        Some(session.id),
        Some(turn.id),
    )
    .await;

    service.settle_run(turn.id).await.unwrap();
    let settled = AutomationRun::find_by_task_run(pool, turn.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(settled.outcome, AutomationOutcome::Reported);
    assert_eq!(
        settled.detail.as_deref(),
        Some("the cloud result waits for your choice")
    );
}

async fn insert_run(
    runtime: &LocalRuntime,
    automation: &Automation,
    outcome: AutomationOutcome,
    session: Option<Uuid>,
    turn: Option<Uuid>,
) -> AutomationRun {
    let mut run = AutomationRun::new(
        automation.id,
        Utc::now(),
        AutomationTrigger::Schedule,
        outcome,
    );
    run.session_id = session;
    run.task_run_id = turn;
    run.insert(runtime.db().pool()).await.unwrap();
    run
}

#[tokio::test]
async fn a_run_left_running_by_a_dead_turn_does_not_block_the_automation_forever() {
    let temp = tempfile::tempdir().unwrap();
    let (_environment, runtime) = runtime(&temp).await;
    let project = project(&runtime, &temp.path().join("repo")).await;
    let automation = due_automation(&runtime, &project, Duration::minutes(1), Some("exit 1")).await;
    let session = TaskRecord::new(project.id, "deps", None);
    session.insert(runtime.db().pool()).await.unwrap();
    let turn = finished_turn(&runtime, &session, "done").await;
    sqlx::query("UPDATE task_runs SET status = 'failed' WHERE id = ?")
        .bind(turn.id)
        .execute(runtime.db().pool())
        .await
        .unwrap();
    let stuck = insert_run(
        &runtime,
        &automation,
        AutomationOutcome::Running,
        Some(session.id),
        Some(turn.id),
    )
    .await;

    AutomationService::new(&runtime)
        .tick(Utc::now())
        .await
        .unwrap();

    let all = runs(&runtime, &automation).await;
    let settled = all.iter().find(|r| r.id == stuck.id).unwrap();
    assert_eq!(settled.outcome, AutomationOutcome::Failed);
    // The due occurrence was considered on its own merits, not as an overlap.
    assert_eq!(all[0].outcome, AutomationOutcome::SkippedPrecheck);
}

#[tokio::test]
async fn pausing_during_a_precheck_sticks_and_other_automations_do_not_wait() {
    let temp = tempfile::tempdir().unwrap();
    let (_environment, runtime) = runtime(&temp).await;
    let project = project(&runtime, &temp.path().join("repo")).await;
    let pool = runtime.db().pool();
    let slow = due_automation(
        &runtime,
        &project,
        Duration::minutes(2),
        Some("sleep 3; exit 1"),
    )
    .await;
    let quick = due_automation(&runtime, &project, Duration::minutes(1), Some("exit 1")).await;

    let ticking = {
        let runtime = runtime.clone();
        tokio::spawn(async move { AutomationService::new(&runtime).tick(Utc::now()).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert_eq!(
        runs(&runtime, &quick).await[0].outcome,
        AutomationOutcome::SkippedPrecheck,
        "a slow precheck holds back no one else"
    );
    assert_eq!(
        runs(&runtime, &slow).await[0].outcome,
        AutomationOutcome::Running
    );
    AutomationService::new(&runtime)
        .update(
            slow.id,
            UpdateAutomation {
                enabled: Some(false),
                ..UpdateAutomation::default()
            },
        )
        .await
        .unwrap();
    ticking.await.unwrap().unwrap();

    let saved = Automation::get(pool, slow.id).await.unwrap();
    assert!(!saved.enabled, "the pause survives the run it overlapped");
    assert!(saved.next_run_at.unwrap() > Utc::now());
}

#[tokio::test]
async fn a_skip_after_a_report_hides_neither_the_report_nor_its_session() {
    let temp = tempfile::tempdir().unwrap();
    let (_environment, runtime) = runtime(&temp).await;
    let project = project(&runtime, &temp.path().join("repo")).await;
    let automation = due_automation(&runtime, &project, Duration::minutes(1), None).await;
    let session = TaskRecord::new(project.id, "deps", None);
    session.insert(runtime.db().pool()).await.unwrap();
    let turn = finished_turn(&runtime, &session, "a finding").await;
    let reported = insert_run(
        &runtime,
        &automation,
        AutomationOutcome::Reported,
        Some(session.id),
        Some(turn.id),
    )
    .await;
    insert_run(
        &runtime,
        &automation,
        AutomationOutcome::SkippedPrecheck,
        None,
        None,
    )
    .await;

    let list = AutomationService::new(&runtime).list().await.unwrap();
    assert!(list.automations[0].unread);
    assert_eq!(list.session_runs.len(), 1);
    assert_eq!(list.session_runs[0].id, reported.id);
    assert!(list.quiet_session_ids.is_empty());
}

#[tokio::test]
async fn deleting_a_session_or_project_leaves_no_dangling_automation() {
    let temp = tempfile::tempdir().unwrap();
    let (_environment, runtime) = runtime(&temp).await;
    let project = project(&runtime, &temp.path().join("repo")).await;
    let pool = runtime.db().pool();
    let automation = due_automation(&runtime, &project, Duration::minutes(1), None).await;
    let session = TaskRecord::new(project.id, "deps", None);
    session.insert(pool).await.unwrap();
    sqlx::query("UPDATE automations SET session_id = ? WHERE id = ?")
        .bind(session.id)
        .bind(automation.id)
        .execute(pool)
        .await
        .unwrap();
    insert_run(
        &runtime,
        &automation,
        AutomationOutcome::Reported,
        Some(session.id),
        None,
    )
    .await;

    sqlx::query("DELETE FROM task_records WHERE id = ?")
        .bind(session.id)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        Automation::get(pool, automation.id)
            .await
            .unwrap()
            .session_id,
        None
    );
    assert_eq!(runs(&runtime, &automation).await[0].session_id, None);

    sqlx::query("DELETE FROM project_records WHERE id = ?")
        .bind(project.id)
        .execute(pool)
        .await
        .unwrap();
    assert!(Automation::list(pool).await.unwrap().is_empty());
    assert!(AutomationRun::list_all(pool).await.unwrap().is_empty());
}

/// How many "automations changed" signals the app event bus has carried.
fn change_signals(runtime: &LocalRuntime) -> usize {
    use futures::{FutureExt, StreamExt};
    // The UI event log delivers what it holds at once, then waits.
    let mut events = runtime.events().ui_events();
    let mut count = 0;
    while let Some(Some(entry)) = events.next().now_or_never() {
        if matches!(entry, LogEntry::UiEvent(payload)
            if payload.kind == log_types::UiEventKind::AutomationsChanged)
        {
            count += 1;
        }
    }
    count
}

#[tokio::test]
async fn every_change_to_an_automation_reaches_the_app_event_bus() {
    // Automations change from the CLI and other windows too; an open window
    // learns about them only from this signal.
    let temp = tempfile::tempdir().unwrap();
    let (_environment, runtime) = runtime(&temp).await;
    let project = project(&runtime, &temp.path().join("repo")).await;
    let service = AutomationService::new(&runtime);
    assert_eq!(change_signals(&runtime), 0);

    let view = service
        .create(CreateAutomation {
            project_id: project.id,
            prompt: "check the deps".into(),
            schedule: Schedule::Daily {
                time: "09:00".into(),
            },
            timezone: "Asia/Tokyo".into(),
            name: None,
            executor_profile: None,
            use_worktree: Some(false),
            reuse_session: None,
            session_id: None,
            precheck_command: None,
            precheck_timeout_secs: None,
            notify: None,
            missed_run_grace_minutes: None,
            enabled: None,
        })
        .await
        .unwrap();
    assert_eq!(change_signals(&runtime), 1, "create");

    service
        .update(
            view.id,
            UpdateAutomation {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(change_signals(&runtime), 2, "update");

    service.mark_read(view.id).await.unwrap();
    assert_eq!(change_signals(&runtime), 3, "mark read");

    service.delete(view.id).await.unwrap();
    assert_eq!(change_signals(&runtime), 4, "delete");

    // A refused change changes nothing and says so to nobody.
    assert!(service.delete(view.id).await.is_err());
    assert_eq!(change_signals(&runtime), 4, "failed delete");
}
