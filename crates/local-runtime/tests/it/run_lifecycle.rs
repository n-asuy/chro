//! A run's lifecycle under the supervisor, with drivers that stand in for an
//! agent: how a turn ends decides the run's phase and its task's status, a
//! stop is a request the run honours before it ends, and everything after a
//! turn happens once.

use std::{sync::Arc, time::Duration};

use approvals::{ApprovalActor, ApprovalStatus, CreateApprovalRequest};
use db::{
    models::{AgentProfile, ProjectRecord, TaskRecord, TaskRun, TaskSession},
    types::{RunPhase, RunStatus, TaskStatus},
};
use events::RunTransition;
use executors::{ProcessExit, RunOutcome};
use futures::future::BoxFuture;
use local_runtime::{ExecutionStartParams, TaskService};
use local_runtime::{LocalRuntime, RunContext, RunDriver, RunEnd};
use log_types::LogEntry;
use server_contract::{BaseCodingAgent, ExecutorProfileId};
use tokio::sync::Notify;
use uuid::Uuid;

use super::support;

/// A driver that records a line and an agent session id, waits for its cue,
/// and ends the way it was told to. Asked to stop, it takes `stop_delay` to
/// let go, as an agent ending its turn does.
struct Scripted {
    outcome: RunOutcome,
    cue: Arc<Notify>,
    stop_delay: Duration,
    before_end: Option<Box<dyn Fn(Uuid) -> BoxFuture<'static, ()> + Send + Sync>>,
}

impl Scripted {
    fn ending(outcome: RunOutcome) -> Self {
        Self {
            outcome,
            cue: Arc::new(Notify::new()),
            stop_delay: Duration::ZERO,
            before_end: None,
        }
    }
}

impl RunDriver for Scripted {
    fn drive<'a>(&'a self, run: &'a RunContext) -> BoxFuture<'a, RunEnd> {
        Box::pin(async move {
            run.log
                .record(LogEntry::Stdout("working".to_string()))
                .await;
            run.log.store().push_session_id("agent-session-1");
            tokio::select! {
                () = self.cue.notified() => {}
                () = run.stop.cancelled() => {
                    tokio::time::sleep(self.stop_delay).await;
                    return RunEnd::reported(RunOutcome::Cancelled);
                }
            }
            if let Some(before_end) = &self.before_end {
                before_end(run.run_id()).await;
            }
            RunEnd::reported(self.outcome.clone())
        })
    }
}

struct Session {
    task_id: Uuid,
    run_id: Uuid,
    session_id: Uuid,
}

/// A task with one registered (pending) run and its session row.
async fn registered_run(runtime: &LocalRuntime) -> Session {
    registered_run_by(runtime, None).await
}

/// A registered run that records `agent` as the agent it runs with.
async fn registered_run_by(runtime: &LocalRuntime, agent: Option<ExecutorProfileId>) -> Session {
    let pool = runtime.db().pool();
    let project = ProjectRecord::ensure_with_name_hint(pool, "/tmp/lifecycle-repo", None)
        .await
        .unwrap()
        .project;
    let task = TaskRecord::new(project.id, "lifecycle", None);
    task.insert(pool).await.unwrap();
    let mut run = TaskRun::new_local(task.id, None);
    run.executor = agent;
    TaskService::new(runtime)
        .insert_live_run(&run)
        .await
        .unwrap();
    let agent = AgentProfile::ensure_default_desktop_profile(pool)
        .await
        .unwrap();
    let mut session = TaskSession::new(task.id, agent, Some("go".into()));
    session.task_run_id = Some(run.id);
    session.insert(pool).await.unwrap();
    Session {
        task_id: task.id,
        run_id: run.id,
        session_id: session.id,
    }
}

fn params(session: &Session) -> ExecutionStartParams {
    ExecutionStartParams {
        wake_reports: Vec::new(),
        task_run_id: session.run_id,
        executor_session_id: session.session_id,
        prompt: "go".into(),
        workspace_path: std::env::temp_dir(),
        resume_session_id: None,
        fork_session: false,
        session_title_request: None,
    }
}

async fn run_of(runtime: &LocalRuntime, run_id: Uuid) -> TaskRun {
    TaskRun::get(runtime.db().pool(), run_id).await.unwrap()
}

async fn task_of(runtime: &LocalRuntime, task_id: Uuid) -> TaskRecord {
    TaskRecord::get(runtime.db().pool(), task_id).await.unwrap()
}

/// Wait until the run is terminal.
async fn ended(runtime: &LocalRuntime, run_id: Uuid) -> TaskRun {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let run = run_of(runtime, run_id).await;
            if run.phase().is_terminal() {
                return run;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the run ends")
}

/// Transitions published for `run_id` until it is terminal.
async fn transitions_until_end(
    mut runs: tokio::sync::broadcast::Receiver<events::RunEvent>,
    run_id: Uuid,
) -> Vec<RunTransition> {
    let mut seen = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let event = runs.recv().await.unwrap();
            if event.run.id != run_id {
                continue;
            }
            if let Some(transition) = event.transition {
                seen.push(transition);
                if transition.to.is_terminal() {
                    break;
                }
            }
        }
    })
    .await
    .expect("the run's end is published");
    seen
}

#[tokio::test(flavor = "multi_thread")]
async fn a_completed_turn_completes_its_run_and_settles_once() {
    let _environment = support::environment().await;
    let temp = tempfile::tempdir().unwrap();
    support::configure(&temp);
    let runtime = support::bootstrap_runtime(&temp).await;
    let session = registered_run(&runtime).await;
    assert_eq!(
        task_of(&runtime, session.task_id).await.status,
        TaskStatus::InProgress,
        "a task is in progress once it has a run"
    );
    let transitions = tokio::spawn(transitions_until_end(
        runtime.events().subscribe_runs(),
        session.run_id,
    ));

    let driver = Scripted::ending(RunOutcome::Succeeded);
    let cue = driver.cue.clone();
    runtime
        .start_run_with(params(&session), Box::new(driver))
        .await
        .unwrap();
    let task = task_of(&runtime, session.task_id).await;
    assert_eq!(task.active_session_id, Some(session.session_id));
    assert!(TaskService::new(&runtime)
        .turn_in_flight(session.task_id)
        .await
        .unwrap());
    cue.notify_one();

    let run = ended(&runtime, session.run_id).await;
    assert_eq!(run.status, RunStatus::Completed);
    assert_eq!(run.failure, None);
    assert_eq!(
        transitions.await.unwrap(),
        vec![
            RunTransition {
                from: RunPhase::Pending,
                to: RunPhase::Running
            },
            RunTransition {
                from: RunPhase::Running,
                to: RunPhase::Completed
            },
        ]
    );
    let task = task_of(&runtime, session.task_id).await;
    assert_eq!(task.status, TaskStatus::Completed);
    assert_eq!(task.active_session_id, None);
    // The agent's session id is stored before the run ends.
    let session_row = TaskSession::find_by_id(runtime.db().pool(), session.session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        session_row.external_session_id.as_deref(),
        Some("agent-session-1")
    );
    // The durable log holds what the turn recorded, then its end.
    let log = runtime.fetch_logs(session.run_id).await.unwrap();
    assert_eq!(
        log,
        vec![LogEntry::Stdout("working".into()), LogEntry::Finished]
    );
}

/// An agent killed by a signal failed its turn: the run fails, says why, and
/// the task is failed, never completed.
#[tokio::test(flavor = "multi_thread")]
async fn a_crashed_agent_fails_the_run_and_says_why() {
    let _environment = support::environment().await;
    let temp = tempfile::tempdir().unwrap();
    support::configure(&temp);
    let runtime = support::bootstrap_runtime(&temp).await;
    let session = registered_run(&runtime).await;

    let driver = Scripted::ending(RunOutcome::Crashed {
        exit: ProcessExit {
            code: None,
            signal: Some("9".into()),
        },
    });
    let cue = driver.cue.clone();
    runtime
        .start_run_with(params(&session), Box::new(driver))
        .await
        .unwrap();
    cue.notify_one();

    let run = ended(&runtime, session.run_id).await;
    assert_eq!(run.status, RunStatus::Failed);
    let task = task_of(&runtime, session.task_id).await;
    assert_eq!(task.status, TaskStatus::Failed);
    assert_eq!(task.active_session_id, None);
}

/// The supervisor reads every run's log in the dialect of the agent the run
/// records, whatever drives the turn: a driver only records raw lines.
#[tokio::test(flavor = "multi_thread")]
async fn the_supervisor_normalizes_the_log_of_every_driver() {
    let _environment = support::environment().await;
    let temp = tempfile::tempdir().unwrap();
    support::configure(&temp);
    let runtime = support::bootstrap_runtime(&temp).await;
    let session = registered_run_by(
        &runtime,
        Some(ExecutorProfileId::new(BaseCodingAgent::ClaudeCode)),
    )
    .await;

    let reply = serde_json::json!({
        "type": "assistant",
        "message": {"role": "assistant", "content": [{"type": "text", "text": "normalized reply"}]},
    });
    let driver = Recording {
        line: format!("{reply}\n"),
        cue: Arc::new(Notify::new()),
    };
    let cue = driver.cue.clone();
    runtime
        .start_run_with(params(&session), Box::new(driver))
        .await
        .unwrap();
    let store = runtime
        .msg_stores()
        .read()
        .await
        .get(&session.run_id)
        .cloned()
        .expect("a running run has a live store");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let normalized = store.history().iter().any(|entry| {
                matches!(entry, LogEntry::JsonPatch(patch) if patch.to_string().contains("normalized reply"))
            });
            if normalized {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the agent's reply becomes a conversation entry");
    cue.notify_one();
    assert_eq!(
        ended(&runtime, session.run_id).await.status,
        RunStatus::Completed
    );
}

/// A driver that records one raw line and starts nothing else.
struct Recording {
    line: String,
    cue: Arc<Notify>,
}

impl RunDriver for Recording {
    fn drive<'a>(&'a self, run: &'a RunContext) -> BoxFuture<'a, RunEnd> {
        Box::pin(async move {
            run.log.record(LogEntry::Stdout(self.line.clone())).await;
            self.cue.notified().await;
            RunEnd::reported(RunOutcome::Succeeded)
        })
    }
}

/// A stop is a request: the run is stopping, and busy, until its driver has
/// let go; then it is cancelled and the session is idle, not archived.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_run_is_busy_until_its_agent_is_gone() {
    let _environment = support::environment().await;
    let temp = tempfile::tempdir().unwrap();
    support::configure(&temp);
    let runtime = support::bootstrap_runtime(&temp).await;
    let session = registered_run(&runtime).await;

    let mut driver = Scripted::ending(RunOutcome::Succeeded);
    driver.stop_delay = Duration::from_millis(500);
    runtime
        .start_run_with(params(&session), Box::new(driver))
        .await
        .unwrap();

    let stopped = runtime.stop_run(session.run_id).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while run_of(&runtime, session.run_id).await.phase() != RunPhase::Stopping {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the run turns stopping");
    let tasks = TaskService::new(&runtime);
    assert!(
        tasks.turn_in_flight(session.task_id).await.unwrap(),
        "a stopping run still counts as busy"
    );

    tokio::time::timeout(Duration::from_secs(10), stopped)
        .await
        .expect("the stop completes once the agent let go");
    let run = run_of(&runtime, session.run_id).await;
    assert_eq!(run.status, RunStatus::Cancelled);
    assert!(run.stop_requested_at.is_some());
    assert!(!tasks.turn_in_flight(session.task_id).await.unwrap());
    let task = task_of(&runtime, session.task_id).await;
    assert_eq!(task.status, TaskStatus::Completed);
    assert_eq!(task.archived_at, None);
}

/// An approval nobody answered before the turn ended is closed by the
/// system, never recorded as a person's answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_turns_open_approvals_close_by_the_system_when_it_ends() {
    let _environment = support::environment().await;
    let temp = tempfile::tempdir().unwrap();
    support::configure(&temp);
    let runtime = support::bootstrap_runtime(&temp).await;
    let session = registered_run(&runtime).await;

    let approvals = runtime.approvals().clone();
    let mut driver = Scripted::ending(RunOutcome::Succeeded);
    driver.before_end = Some(Box::new(move |run_id| {
        let approvals = approvals.clone();
        Box::pin(async move {
            approvals
                .create(CreateApprovalRequest {
                    task_run_id: run_id,
                    tool_name: "Bash".into(),
                    tool_input: serde_json::json!({"command": "ls"}),
                })
                .await
                .unwrap();
        })
    }));
    let cue = driver.cue.clone();
    runtime
        .start_run_with(params(&session), Box::new(driver))
        .await
        .unwrap();
    cue.notify_one();
    ended(&runtime, session.run_id).await;

    let records = runtime
        .approvals()
        .list_for_run(session.run_id)
        .await
        .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].status, ApprovalStatus::TimedOut);
    assert_eq!(records[0].responded_by, Some(ApprovalActor::System));
}

/// A run an earlier process left running fails at startup, with a reason;
/// a run of this server is left alone.
#[tokio::test(flavor = "multi_thread")]
async fn the_startup_sweep_fails_orphans_and_keeps_live_runs() {
    let _environment = support::environment().await;
    let temp = tempfile::tempdir().unwrap();
    support::configure(&temp);
    let runtime = support::bootstrap_runtime(&temp).await;
    let orphan = registered_run(&runtime).await;
    sqlx::query("UPDATE task_runs SET status = 'running' WHERE id = ?")
        .bind(orphan.run_id)
        .execute(runtime.db().pool())
        .await
        .unwrap();
    let live = registered_run(&runtime).await;
    let driver = Scripted::ending(RunOutcome::Succeeded);
    let cue = driver.cue.clone();
    runtime
        .start_run_with(params(&live), Box::new(driver))
        .await
        .unwrap();

    runtime.cleanup_orphan_executions().await.unwrap();

    let swept = run_of(&runtime, orphan.run_id).await;
    assert_eq!(swept.status, RunStatus::Failed);
    assert!(swept.failure.is_some());
    assert_eq!(
        task_of(&runtime, orphan.task_id).await.status,
        TaskStatus::Failed
    );
    assert_eq!(
        run_of(&runtime, live.run_id).await.status,
        RunStatus::Running
    );
    cue.notify_one();
    ended(&runtime, live.run_id).await;
}

/// A run that never launched is stopped by cancelling it, and whoever
/// follows its log sees it end.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_stopped_before_it_launches_is_cancelled_and_never_launches() {
    let _environment = support::environment().await;
    let temp = tempfile::tempdir().unwrap();
    support::configure(&temp);
    let runtime = support::bootstrap_runtime(&temp).await;
    let session = registered_run(&runtime).await;

    runtime.stop_run(session.run_id).await.unwrap().await;
    assert_eq!(
        run_of(&runtime, session.run_id).await.status,
        RunStatus::Cancelled
    );

    // Provisioning that finishes afterwards does not start it.
    let driver = Scripted::ending(RunOutcome::Succeeded);
    runtime
        .start_run_with(params(&session), Box::new(driver))
        .await
        .unwrap();
    let run = run_of(&runtime, session.run_id).await;
    assert_eq!(run.status, RunStatus::Cancelled);
    assert_eq!(run.started_at, None);
}

#[tokio::test]
async fn shared_edit_waits_for_parent_and_never_auto_commits_the_borrowed_checkout() {
    let _environment = support::environment().await;
    let temp = tempfile::tempdir().unwrap();
    support::configure(&temp);
    let runtime = support::bootstrap_runtime(&temp).await;
    let repo = temp.path().join("repo");
    support::init_repo(&repo);
    support::git(&repo, &["commit", "--allow-empty", "-m", "base"]);
    let head = support::git(&repo, &["rev-parse", "HEAD"]);
    std::fs::write(repo.join("dirty"), "parent").unwrap();
    let parent = registered_run(&runtime).await;
    let editor = registered_run(&runtime).await;
    let reviewer = registered_run(&runtime).await;
    let cancelled = registered_run(&runtime).await;
    for session in [&editor, &reviewer, &cancelled] {
        sqlx::query(
            "INSERT INTO shared_delegations (task_id, path, branch, read_only) VALUES (?, ?, 'main', ?)",
        )
        .bind(session.task_id)
        .bind(repo.to_str().unwrap())
        .bind(session.task_id == reviewer.task_id)
        .execute(runtime.db().pool())
        .await
        .unwrap();
    }
    let start = |session: &Session, driver: Scripted| {
        let mut request = params(session);
        request.workspace_path = repo.clone();
        runtime.start_run_with(request, Box::new(driver))
    };
    // Signal entry to the driver only after the supervisor has taken its permit.
    let entered = Arc::new(Notify::new());
    let signal = entered.clone();
    let release = Arc::new(Notify::new());
    let unblock = release.clone();
    let mut writer = Scripted::ending(RunOutcome::Cancelled);
    writer.cue.notify_one();
    writer.before_end = Some(Box::new(move |_| {
        signal.notify_one();
        let unblock = unblock.clone();
        Box::pin(async move { unblock.notified().await })
    }));
    start(&parent, writer).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let ready = || {
        let driver = Scripted::ending(RunOutcome::Succeeded);
        driver.cue.notify_one();
        driver
    };
    start(&editor, ready()).await.unwrap();
    start(&cancelled, ready()).await.unwrap();
    start(&reviewer, ready()).await.unwrap();
    let stop = runtime.stop_run(cancelled.run_id).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), stop)
        .await
        .unwrap();
    assert_eq!(
        ended(&runtime, cancelled.run_id).await.status,
        RunStatus::Cancelled
    );
    assert_eq!(
        ended(&runtime, reviewer.run_id).await.status,
        RunStatus::Completed
    );
    assert!(!run_of(&runtime, editor.run_id).await.phase().is_terminal());
    release.notify_one();
    assert_eq!(
        ended(&runtime, editor.run_id).await.status,
        RunStatus::Completed
    );
    // A subsequent ordinary turn must wait until editor settlement lets go.
    let next = registered_run(&runtime).await;
    let idle = Scripted::ending(RunOutcome::Cancelled);
    idle.cue.notify_one();
    start(&next, idle).await.unwrap();
    assert_eq!(
        ended(&runtime, next.run_id).await.status,
        RunStatus::Cancelled
    );
    assert_eq!(support::git(&repo, &["rev-parse", "HEAD"]), head);
    assert_eq!(support::git(&repo, &["status", "--porcelain"]), "?? dirty");
}
