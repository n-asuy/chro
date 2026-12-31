//! The run supervisor: the one owner of a run's lifecycle.
//!
//! A run moves through [`RunPhase`]s only by [`transition`], and only the
//! supervisor writes the result: the run's row, its projection onto the
//! task ([`task_status_after`]) and the [`RunTransition`] event, in one
//! transaction and one publish. A [`RunDriver`] (an agent on this computer,
//! a Cloud machine, a remote host) runs the turn and reports how it ended;
//! everything before and after it (the ordered log and its normalizer,
//! pending approvals, the terminal state, the post-run settlement) happens
//! here once for every driver.
//!
//! A stop is a request: the driver ends its turn, and the run turns
//! `Cancelled` when its process is actually gone. Until then it is
//! `Stopping`, which still counts as busy.

use std::{
    collections::{HashMap, HashSet},
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    sync::Arc,
};

use approvals::Approvals;
use db::{
    models::{TaskRecord, TaskRun},
    types::{RunPhase, RunStatus, TaskStatus},
    DBService,
};
use events::{EventService, MsgStore, RunTransition};
use executors::{executors::hermes_api, ExecutorConfigs, RunOutcome, StandardCodingAgentExecutor};
use futures::{future::BoxFuture, FutureExt};
use log_types::LogEntry;
use server_contract::{ExecutionLocation, ExecutorProfileId};
use tokio::sync::{watch, Mutex};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};
use uuid::Uuid;

use super::run_log::{self, RunLog, RunLogWriter};
use crate::shared_workspace::{CheckoutGates, SharedWorkspace};
use crate::{
    container::ContainerError, session_tokens::SessionTokens, ExecutionStartParams, LocalRuntime,
    MsgStoreMap,
};

/// What moves a run between phases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RunInput {
    /// The driver started the turn.
    Launched(Vec<Uuid>),
    /// Someone asked the run to stop.
    StopRequested,
    /// The turn ended this way.
    Ended(RunOutcome),
    /// The run could not be started (provisioning failed).
    LaunchFailed,
    /// No process of this server runs it (found at startup).
    Orphaned,
}

/// The phase `input` moves a run in `from` to, or `None` when it does not
/// move it. Terminal phases are final.
pub(crate) fn transition(from: RunPhase, input: &RunInput) -> Option<RunPhase> {
    use RunPhase::*;
    if from.is_terminal() {
        return None;
    }
    match (from, input) {
        (Pending, RunInput::Launched(_)) => Some(Running),
        (_, RunInput::Launched(_)) => None,
        // Nothing was started, so nothing is left to stop.
        (Pending, RunInput::StopRequested) => Some(Cancelled),
        (Running, RunInput::StopRequested) => Some(Stopping),
        (_, RunInput::StopRequested) => None,
        (_, RunInput::Ended(outcome)) => Some(match outcome {
            RunOutcome::Succeeded => Completed,
            RunOutcome::Cancelled => Cancelled,
            RunOutcome::Failed { .. } | RunOutcome::Crashed { .. } => Failed,
        }),
        (_, RunInput::LaunchFailed | RunInput::Orphaned) => Some(Failed),
    }
}

/// The status a task takes when its run reaches `phase`. A stopped turn
/// leaves the session idle, not archived (`TaskStatus::Cancelled` is the
/// archive).
pub(crate) fn task_status_after(phase: RunPhase) -> TaskStatus {
    match phase {
        RunPhase::Pending | RunPhase::Running | RunPhase::Stopping => TaskStatus::InProgress,
        RunPhase::Completed | RunPhase::Cancelled => TaskStatus::Completed,
        RunPhase::Failed => TaskStatus::Failed,
    }
}

/// How a turn ended, as its driver reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct RunEnd {
    pub(crate) outcome: RunOutcome,
    /// Why chro failed the run itself, shown as the conversation's last
    /// entry. `None` when the agent's own log tells how it ended.
    pub(crate) failure: Option<String>,
    /// The exit code of the agent's process, when it exited with one.
    pub(crate) exit_code: Option<i32>,
}

impl RunEnd {
    /// The turn ended the way the agent's own protocol reported.
    pub fn reported(outcome: RunOutcome) -> Self {
        Self {
            outcome,
            failure: None,
            exit_code: None,
        }
    }

    /// chro could not run the turn, or lost it.
    pub(crate) fn failed(reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self {
            outcome: RunOutcome::Failed {
                reason: reason.clone(),
            },
            failure: Some(reason),
            exit_code: None,
        }
    }
}

/// One run, as its driver sees it.
pub struct RunContext {
    pub(crate) shared: Option<SharedWorkspace>,
    pub params: ExecutionStartParams,
    /// Every entry the turn produces is recorded here, in order. The
    /// supervisor already reads it into conversation entries; a driver
    /// records raw lines only.
    pub log: RunLog,
    /// Fires when the run is asked to stop. The driver then ends its turn
    /// and returns once nothing of it runs any more.
    pub stop: CancellationToken,
}

impl RunContext {
    pub fn run_id(&self) -> Uuid {
        self.params.task_run_id
    }
}

/// Runs one turn somewhere and says how it ended.
pub trait RunDriver: Send + Sync + 'static {
    fn drive<'a>(&'a self, run: &'a RunContext) -> BoxFuture<'a, RunEnd>;
}

struct LiveRun {
    stop: CancellationToken,
    ended: watch::Receiver<bool>,
    /// `None` once the run's log has ended: later entries go to its file.
    log: Option<RunLog>,
}

/// The live runs of this server and the single writer of every run's
/// lifecycle.
#[derive(Clone)]
pub(crate) struct RunSupervisor {
    db: DBService,
    events: EventService,
    approvals: Approvals,
    logs_dir: PathBuf,
    stores: MsgStoreMap,
    ended: Arc<Mutex<HashMap<Uuid, watch::Sender<bool>>>>,
    session_tokens: SessionTokens,
    live: Arc<Mutex<HashMap<Uuid, LiveRun>>>,
    admission: Arc<Mutex<crate::turn_admission::TurnAdmission>>,
    checkouts: Arc<CheckoutGates>,
}

impl RunSupervisor {
    pub(crate) fn new(
        db: DBService,
        events: EventService,
        approvals: Approvals,
        logs_dir: PathBuf,
        session_tokens: SessionTokens,
    ) -> Self {
        Self {
            db,
            events,
            approvals,
            logs_dir,
            stores: Arc::default(),
            ended: Arc::default(),
            session_tokens,
            live: Arc::new(Mutex::new(HashMap::new())),
            admission: Arc::default(),
            checkouts: Arc::default(),
        }
    }

    /// Closing admission and counting runs is atomic with registration. A
    /// terminal DB row may still have a live driver flushing or committing;
    /// include that registry until all its settlement has finished.
    pub(crate) async fn quiesce(
        &self,
    ) -> Result<server_contract::QuiesceAcknowledgement, ContainerError> {
        let mut admission = self.admission.lock().await;
        let generation = admission.quiesce();
        let live = self.live.lock().await;
        let mut runs: HashSet<Uuid> =
            sqlx::query_scalar("SELECT id FROM task_runs WHERE status IN ('pending', 'running')")
                .fetch_all(self.db.pool())
                .await?
                .into_iter()
                .collect();
        runs.extend(live.keys().copied());
        Ok(server_contract::QuiesceAcknowledgement {
            running_runs: u32::try_from(runs.len()).unwrap_or(u32::MAX),
            generation,
            active_connections: 0,
            active_sign_ins: 0,
        })
    }

    pub(crate) async fn resume(&self) -> server_contract::ResumeAcknowledgement {
        server_contract::ResumeAcknowledgement {
            generation: self.admission.lock().await.resume(),
            accepting_turns: true,
        }
    }

    /// The live store of every run that has one; only the supervisor adds
    /// or removes them.
    pub(crate) fn stores(&self) -> &MsgStoreMap {
        &self.stores
    }

    /// The run's live store, registered if it has none yet. Clients follow
    /// a run's log as soon as its row reaches them, before it launches.
    pub(crate) async fn store_for(&self, run_id: Uuid) -> Arc<MsgStore> {
        let store = self
            .stores
            .write()
            .await
            .entry(run_id)
            .or_insert_with(|| Arc::new(MsgStore::new()))
            .clone();
        self.ended
            .lock()
            .await
            .entry(run_id)
            .or_insert_with(|| watch::channel(false).0);
        store
    }

    /// Register a run about to execute: its live store, its row (pending)
    /// and its task, in progress from the moment it has a run. A turn on an
    /// archived session brings it back.
    pub(crate) async fn register(&self, run: &TaskRun) -> Result<(), ContainerError> {
        let admission = self.admission.lock().await;
        admission.check().map_err(ContainerError::BadRequest)?;
        self.store_for(run.id).await;
        if let Err(err) = run.insert(self.db.pool()).await {
            self.release(run.id).await;
            return Err(err.into());
        }
        sqlx::query(
            "UPDATE task_records SET status = ?, archived_at = NULL, archive_reason = NULL,
             updated_at = datetime('now', 'subsec') WHERE id = ? AND status != ?",
        )
        .bind(task_status_after(RunPhase::Pending))
        .bind(run.task_id)
        .bind(task_status_after(RunPhase::Pending))
        .execute(self.db.pool())
        .await?;
        self.events.run_created(run.id).await;
        self.events.task_changed(run.task_id).await;
        Ok(())
    }

    /// The live store of a run that is registered or running.
    pub(crate) async fn live_store(&self, run_id: Uuid) -> Option<Arc<MsgStore>> {
        self.stores.read().await.get(&run_id).cloned()
    }

    pub(crate) async fn is_live(&self, run_id: Uuid) -> bool {
        self.live.lock().await.contains_key(&run_id)
    }

    /// The log of a live run.
    pub(crate) async fn log_of(&self, run_id: Uuid) -> Option<RunLog> {
        self.live
            .lock()
            .await
            .get(&run_id)
            .and_then(|live| live.log.clone())
    }

    /// A terminal DB row can still be auto-committing or reporting to its
    /// parent. The end signal is retired only after that work finishes.
    pub(crate) async fn unsettled(&self, runs: &[Uuid]) -> Vec<Uuid> {
        let pending = self.ended.lock().await;
        runs.iter()
            .copied()
            .filter(|id| pending.contains_key(id))
            .collect()
    }

    /// Resolves when the registered or live run `run_id` has ended; `None`
    /// when it is neither registered nor running on this server.
    pub(crate) async fn ended(&self, run_id: Uuid) -> Option<BoxFuture<'static, ()>> {
        let mut ended = self.ended.lock().await.get(&run_id)?.subscribe();
        Some(
            async move {
                let _ = ended.wait_for(|ended| *ended).await;
            }
            .boxed(),
        )
    }

    async fn signal_ended(&self, run_id: Uuid) {
        if let Some(ended) = self.ended.lock().await.remove(&run_id) {
            let _ = ended.send(true);
        }
    }

    /// Launch `params`' run with `driver`. A run stopped before it launched
    /// stays stopped.
    ///
    /// Boxed because the recursion closes here: a run's settlement can start
    /// the session's next run, which comes back to this function, and a
    /// recursive future needs one named type to be `Send`.
    pub(crate) fn start(
        &self,
        runtime: LocalRuntime,
        params: ExecutionStartParams,
        location: ExecutionLocation,
        driver: Box<dyn RunDriver>,
    ) -> BoxFuture<'_, Result<(), ContainerError>> {
        async move {
            let run_id = params.task_run_id;
            let mut live = self.live.lock().await;
            if live.contains_key(&run_id) {
                return Err(ContainerError::ExecutionAlreadyRunning(run_id));
            }
            let run = TaskRun::find_by_id(self.db.pool(), run_id)
                .await?
                .ok_or(ContainerError::TaskRunNotFound(run_id))?;
            if run.phase().is_terminal() {
                drop(live);
                info!(%run_id, phase = ?run.phase(), "run ended before it launched");
                self.release(run_id).await;
                return Ok(());
            }
            let shared = SharedWorkspace::load(self.db.pool(), run.task_id).await?;
            if shared.is_some() && location != ExecutionLocation::Computer {
                return Err(ContainerError::BadRequest(
                    "shared delegation is local only",
                ));
            }
            let store = self.store_for(run_id).await;
            let (log, writer) = run_log::open(&self.logs_dir, run_id, store).await?;
            let stop = CancellationToken::new();
            let ended = self
                .ended
                .lock()
                .await
                .entry(run_id)
                .or_insert_with(|| watch::channel(false).0)
                .subscribe();
            live.insert(
                run_id,
                LiveRun {
                    stop: stop.clone(),
                    ended,
                    log: Some(log.clone()),
                },
            );
            // Launched under the registry lock: a stop request now finds the
            // run live and goes through its driver.
            let launched = self
                .apply(
                    run_id,
                    &RunInput::Launched(params.wake_reports.clone()),
                    Some(params.executor_session_id),
                    None,
                )
                .await;
            drop(live);
            if let Err(err) = launched {
                self.live.lock().await.remove(&run_id);
                self.release(run_id).await;
                return Err(err);
            }
            normalize_live_log(
                &location,
                run.executor.as_ref(),
                &log,
                &params.workspace_path,
            );
            let supervisor = self.clone();
            let run = RunContext {
                params,
                log,
                stop,
                shared,
            };
            tokio::spawn(async move {
                supervisor
                    .clone()
                    .supervise(runtime, run, writer, location, driver)
                    .await;
                supervisor.signal_ended(run_id).await;
            });
            Ok(())
        }
        .boxed()
    }

    /// Ask the run to stop. The returned future resolves once the run is
    /// terminal: its process gone and its end recorded.
    pub(crate) async fn stop(
        &self,
        run_id: Uuid,
    ) -> Result<BoxFuture<'static, ()>, ContainerError> {
        let live = self.live.lock().await;
        if let Some(run) = live.get(&run_id) {
            run.stop.cancel();
            let mut ended = run.ended.clone();
            return Ok(async move {
                let _ = ended.wait_for(|ended| *ended).await;
            }
            .boxed());
        }
        // No process of this server runs it: a run still provisioning is
        // cancelled before it launches, and anything else has nothing left
        // to stop.
        let phase = TaskRun::find_by_id(self.db.pool(), run_id)
            .await?
            .map(|run| run.phase());
        let input = match phase {
            Some(RunPhase::Pending) => RunInput::StopRequested,
            Some(RunPhase::Running | RunPhase::Stopping) => RunInput::Ended(RunOutcome::Cancelled),
            _ => return Ok(futures::future::ready(()).boxed()),
        };
        self.apply(run_id, &input, None, None).await?;
        drop(live);
        self.approvals.close_run(run_id).await.ok();
        // Whoever follows its log learns it ended.
        self.release(run_id).await;
        Ok(futures::future::ready(()).boxed())
    }

    /// A run whose provisioning failed before it launched: it fails with
    /// `reason`, which is all its conversation can show.
    pub(crate) async fn fail_unlaunched(&self, run_id: Uuid, reason: &str) {
        let live = self.live.lock().await;
        if live.contains_key(&run_id) {
            return;
        }
        if let Err(err) = TaskRun::record_failure(self.db.pool(), run_id, reason).await {
            warn!(%run_id, error = %err, "failed to record why the unlaunched run failed");
        }
        if let Some(store) = self.stores.read().await.get(&run_id) {
            store.push_patch(log_types::run_failure_patch(&store.history(), reason));
        }
        if let Err(err) = self
            .apply(run_id, &RunInput::LaunchFailed, None, None)
            .await
        {
            warn!(%run_id, error = %err, "failed to mark the unlaunched run failed");
        }
        drop(live);
        self.release(run_id).await;
    }

    /// Drop the live store of a run that will not execute (its session was
    /// deleted, or it never launched). Streams following it end; the log
    /// file stays.
    pub(crate) async fn release(&self, run_id: Uuid) {
        if let Some(store) = self.stores.write().await.remove(&run_id) {
            store.push(LogEntry::Finished);
        }
        self.signal_ended(run_id).await;
    }

    /// At startup: every run left pending or running by an earlier process
    /// fails, its task settles, and the approvals it was waiting on close.
    /// Runs of this server are left alone.
    pub(crate) async fn sweep_orphans(&self) -> Result<(), ContainerError> {
        let live: Vec<Uuid> = self.live.lock().await.keys().copied().collect();
        let candidates =
            sqlx::query_scalar::<_, Uuid>("SELECT id FROM task_runs WHERE status IN (?, ?)")
                .bind(RunStatus::Pending)
                .bind(RunStatus::Running)
                .fetch_all(self.db.pool())
                .await?;
        let mut orphans = 0;
        for run_id in candidates.into_iter().filter(|id| !live.contains(id)) {
            const LOST: &str = "chro stopped while this turn was running.";
            TaskRun::record_failure(self.db.pool(), run_id, LOST).await?;
            self.apply(run_id, &RunInput::Orphaned, None, None).await?;
            orphans += 1;
        }
        if orphans > 0 {
            info!(
                count = orphans,
                "failed runs an earlier process left running"
            );
        }

        // A task can also be stranded in progress with no run at all (a
        // create that never reached its run). Nothing runs it.
        let stranded: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM task_records
             WHERE status = ? AND active_session_id IS NULL
               AND NOT EXISTS (
                   SELECT 1 FROM task_runs WHERE task_id = task_records.id AND status IN (?, ?)
               )",
        )
        .bind(TaskStatus::InProgress)
        .bind(RunStatus::Pending)
        .bind(RunStatus::Running)
        .fetch_all(self.db.pool())
        .await?;
        for task_id in stranded {
            TaskRecord::update_status(self.db.pool(), task_id, TaskStatus::Failed).await?;
            self.events.task_changed(task_id).await;
        }
        self.approvals
            .close_ended_runs()
            .await
            .map_err(anyhow::Error::from)?;
        Ok(())
    }

    /// Apply `input` to the run: the one place a run's phase and its task's
    /// projection are written. Returns the run's phase afterwards.
    ///
    /// `session` is the run's session, which a launched run makes the
    /// task's active one. `exit_code` is recorded with a terminal phase.
    pub(crate) async fn apply(
        &self,
        run_id: Uuid,
        input: &RunInput,
        session: Option<Uuid>,
        exit_code: Option<i32>,
    ) -> Result<RunPhase, ContainerError> {
        let mut tx = db::begin_write(self.db.pool()).await?;
        let run = sqlx::query_as::<_, TaskRun>("SELECT * FROM task_runs WHERE id = ?")
            .bind(run_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(ContainerError::TaskRunNotFound(run_id))?;
        let from = run.phase();
        let Some(to) = transition(from, input) else {
            tx.rollback().await?;
            return Ok(from);
        };
        match to {
            RunPhase::Running => {
                sqlx::query(
                    "UPDATE task_runs SET status = ?, started_at = COALESCE(started_at, datetime('now', 'subsec')),
                     updated_at = datetime('now', 'subsec') WHERE id = ?",
                )
                .bind(RunStatus::Running)
                .bind(run_id)
                .execute(&mut *tx)
                .await?;
                // Commit the wake and its receipts together. A failed
                // launch leaves them pending. A restart cannot deliver an
                // already launched packet twice, even after a transfer.
                if let RunInput::Launched(reports) = input {
                    for report in reports {
                        let result = sqlx::query(
                            "UPDATE task_context_refs SET metadata_json =
                                json_set(metadata_json, '$.delivered', json('true')),
                                updated_at = datetime('now', 'subsec')
                             WHERE id = ? AND task_id = ? AND kind = 'handoff'
                               AND COALESCE(json_extract(metadata_json, '$.delivered'), 0) = 0",
                        )
                        .bind(report)
                        .bind(run.task_id)
                        .execute(&mut *tx)
                        .await?;
                        if result.rows_affected() != 1 {
                            return Err(ContainerError::BadRequest("handoff is no longer pending"));
                        }
                    }
                }
                // A turn on an archived session brings it back.
                sqlx::query(
                    "UPDATE task_records SET status = ?, archived_at = NULL, archive_reason = NULL,
                     active_session_id = COALESCE(?, active_session_id), awaiting_input = 0,
                     updated_at = datetime('now', 'subsec') WHERE id = ?",
                )
                .bind(task_status_after(to))
                .bind(session)
                .bind(run.task_id)
                .execute(&mut *tx)
                .await?;
            }
            RunPhase::Stopping => {
                sqlx::query(
                    "UPDATE task_runs SET stop_requested_at = datetime('now', 'subsec'),
                     updated_at = datetime('now', 'subsec') WHERE id = ?",
                )
                .bind(run_id)
                .execute(&mut *tx)
                .await?;
            }
            RunPhase::Completed | RunPhase::Failed | RunPhase::Cancelled => {
                sqlx::query(
                    "UPDATE task_runs SET status = ?, exit_code = ?, completed_at = datetime('now', 'subsec'),
                     updated_at = datetime('now', 'subsec') WHERE id = ?",
                )
                .bind(to.status())
                .bind(exit_code)
                .bind(run_id)
                .execute(&mut *tx)
                .await?;
                // Neither path has a driver to settle it after a restart.
                // Commit the terminal row and the original parent's receipt
                // together, before a transfer can observe an idle child.
                if matches!(input, RunInput::LaunchFailed | RunInput::Orphaned) {
                    crate::delegation::record_failed_start(&mut tx, &run).await?;
                }
                // The task settles only if this run owns its state: its
                // active session is this run's, or it has none and no other
                // run of the task is in flight. A late end of an older run
                // never clears a newer run's session. A session archived
                // while its turn ran stays archived.
                sqlx::query(
                    "UPDATE task_records
                     SET status = CASE WHEN status = 'cancelled' THEN status ELSE ? END,
                         active_session_id = NULL, awaiting_input = 0,
                         updated_at = datetime('now', 'subsec')
                     WHERE id = ?
                       AND (
                           active_session_id IN (SELECT id FROM task_sessions WHERE task_run_id = ?)
                           OR (
                               active_session_id IS NULL
                               AND NOT EXISTS (
                                   SELECT 1 FROM task_runs
                                   WHERE task_id = ? AND id != ? AND status IN (?, ?)
                               )
                           )
                       )",
                )
                .bind(task_status_after(to))
                .bind(run.task_id)
                .bind(run_id)
                .bind(run.task_id)
                .bind(run_id)
                .bind(RunStatus::Pending)
                .bind(RunStatus::Running)
                .execute(&mut *tx)
                .await?;
            }
            RunPhase::Pending => unreachable!("no input moves a run back to pending"),
        }
        tx.commit().await?;
        info!(%run_id, ?from, ?to, ?input, "run moved");
        self.events
            .run_transitioned(run_id, RunTransition { from, to })
            .await;
        self.events.task_changed(run.task_id).await;
        Ok(to)
    }

    /// Run the turn to its end, then settle it.
    async fn supervise(
        self,
        runtime: LocalRuntime,
        run: RunContext,
        writer: RunLogWriter,
        location: ExecutionLocation,
        driver: Box<dyn RunDriver>,
    ) {
        let run_id = run.run_id();
        let session_ids = spawn_session_id_recorder(
            self.db.clone(),
            self.events.clone(),
            Arc::clone(run.log.store()),
            run.params.executor_session_id,
        );
        // Wait in the detached supervisor. The delegating agent can finish
        // its turn and release the checkout after the CLI call returns.
        let needs_checkout = !run.shared.as_ref().is_some_and(|s| s.read_only)
            && !matches!(location, ExecutionLocation::RemoteHost(_));
        let permit = if needs_checkout {
            tokio::select! {
                biased;
                permit = self.checkouts.enter(&run.params.workspace_path, run.shared.is_some()) => Some(permit),
                () = run.stop.cancelled() => None,
            }
        } else {
            None
        };
        // Only skip a driver that was waiting for the checkout or a
        // cancelled shared delegate. Ordinary drivers own their stop grace.
        let end = if (needs_checkout && permit.is_none())
            || (run.shared.is_some() && run.stop.is_cancelled())
        {
            if let Err(err) = self
                .apply(run_id, &RunInput::StopRequested, None, None)
                .await
            {
                warn!(%run_id, error = %err, "failed to record the stop request");
            }
            RunEnd::reported(RunOutcome::Cancelled)
        } else {
            let drive = AssertUnwindSafe(driver.drive(&run)).catch_unwind();
            tokio::pin!(drive);
            let ended = tokio::select! {
                ended = &mut drive => ended,
                () = run.stop.cancelled() => {
                    if let Err(err) = self.apply(run_id, &RunInput::StopRequested, None, None).await {
                        warn!(%run_id, error = %err, "failed to record the stop request");
                    }
                    drive.await
                }
            };
            ended.unwrap_or_else(|_| RunEnd::failed("The run's driver panicked."))
        };
        self.finish(runtime, run, writer, session_ids, end, location)
            .await;
    }

    /// Everything after a turn, once and in order: its approvals close, its
    /// log ends, its end is recorded, it stops being live, and then the
    /// session settles (auto-commit, summary, delegation, queue).
    async fn finish(
        &self,
        runtime: LocalRuntime,
        run: RunContext,
        writer: RunLogWriter,
        session_ids: tokio::task::JoinHandle<()>,
        end: RunEnd,
        location: ExecutionLocation,
    ) {
        let run_id = run.run_id();
        let session_id = run.params.executor_session_id;
        info!(%run_id, outcome = ?end.outcome, "turn ended");
        crate::perf::record_event(
            "execution_ended",
            serde_json::json!({
                "task_run_id": run_id,
                "outcome": format!("{:?}", end.outcome),
                "exit_code": end.exit_code,
            }),
        );

        // Nothing can act on an answer once the turn is over.
        if let Err(err) = self.approvals.close_run(run_id).await {
            warn!(%run_id, error = %err, "failed to close the run's approvals");
        }
        // chro's own reason, recorded before the terminal state so a cached
        // replay already carries it, and shown to readers following now.
        if let Some(reason) = &end.failure {
            if let Err(err) = TaskRun::record_failure(self.db.pool(), run_id, reason).await {
                warn!(%run_id, error = %err, "failed to record why the run failed");
            }
            let history = run.log.store().history();
            run.log
                .record(LogEntry::from(log_types::run_failure_patch(
                    &history, reason,
                )))
                .await;
        }
        // A timeout would detach these writers and let quiesce report
        // settlement while they still write. Keep the run busy until both end.
        writer.finish(&run.log).await;
        if let Some(live) = self.live.lock().await.get_mut(&run_id) {
            live.log = None;
        }
        if let Err(err) = session_ids.await {
            warn!(%run_id, error = %err, "session id recorder failed");
        }
        self.ensure_session_id(run_id, session_id).await;

        let phase = match self
            .apply(run_id, &RunInput::Ended(end.outcome), None, end.exit_code)
            .await
        {
            Ok(phase) => phase,
            Err(err) => {
                warn!(%run_id, error = %err, "failed to record the end of the run");
                RunPhase::Failed
            }
        };
        self.session_tokens.revoke_run(run_id);
        self.stores.write().await.remove(&run_id);

        let container = &runtime.container;
        if phase == RunPhase::Completed
            && location == ExecutionLocation::Computer
            && run.shared.is_none()
        {
            container
                .try_commit_changes(run_id, &run.params.workspace_path)
                .await;
        }
        let summary = (phase == RunPhase::Completed)
            .then(|| container.spawn_outcome_summary(run_id, session_id));
        // The delegation loop settles after the auto-commit so the handoff
        // can carry the commit the work landed on; the session's queue moves
        // on.
        if let Err(err) = crate::TaskService::new(&runtime)
            .settle_after_run(run_id)
            .await
        {
            warn!(%run_id, error = %err, "post-run settlement failed");
        }
        // The agent may have opened a pull request (`gh pr create`): track
        // it so its mark and the archive after its merge work.
        // Only the owner tracks pull requests for a borrowed branch.
        if run.shared.is_none() {
            if let Err(err) = runtime
                .merge_auto_archive()
                .discover_pull_request(&runtime, run_id, &crate::GhCli::default())
                .await
            {
                warn!(%run_id, error = %err, "pull request discovery failed");
            }
        }
        if let Some(summary) = summary {
            if let Err(err) = summary.await {
                warn!(%run_id, error = %err, "outcome summary task failed");
            }
        }
        // Quiesce cannot acknowledge settlement before the run's writes end.
        self.live.lock().await.remove(&run_id);
    }

    /// Make sure a finished run's agent session id is stored: a follow-up
    /// resumes it. The live recorder stores it as the agent reports it; an
    /// id the normalizer reported only after the log closed is read from the
    /// persisted log.
    async fn ensure_session_id(&self, run_id: Uuid, session_id: Uuid) {
        let stored: Option<Option<String>> =
            sqlx::query_scalar("SELECT external_session_id FROM task_sessions WHERE id = ?")
                .bind(session_id)
                .fetch_optional(self.db.pool())
                .await
                .unwrap_or_default();
        if !matches!(stored, Some(None)) {
            return;
        }
        let logs_dir = self.logs_dir.clone();
        let pool = self.db.pool().clone();
        let derived = async move {
            let raw = crate::log_writer::read_log_entries(&logs_dir, run_id)
                .await
                .ok()?;
            let run = TaskRun::find_by_id(&pool, run_id).await.ok().flatten();
            tokio::task::spawn_blocking(move || crate::run_replay::session_id(run.as_ref(), &raw))
                .await
                .ok()
                .flatten()
        }
        .await;
        if let Some(external) = derived {
            store_session_id(&self.db, &self.events, session_id, &external).await;
        }
    }
}

/// Read the run's raw log into conversation entries as it arrives, in the
/// dialect of whoever writes it: a remote host's runs API, or else the agent
/// the run records. Every driver's log is read here and nowhere else, so no
/// two drivers can read it differently. A run that records no agent chro
/// knows has nothing to read its lines with.
fn normalize_live_log(
    location: &ExecutionLocation,
    agent: Option<&ExecutorProfileId>,
    log: &RunLog,
    workspace: &Path,
) {
    let store = Arc::clone(log.store());
    match (location, agent) {
        (ExecutionLocation::RemoteHost(_), _) => hermes_api::normalize_logs(store),
        (_, Some(agent)) => ExecutorConfigs::get_cached()
            .get_coding_agent_or_default(agent)
            .normalize_logs(store, workspace),
        (_, None) => {}
    }
}

/// Store each new agent session id the run's normalizer reports, as soon as
/// it does, until the run's log ends.
fn spawn_session_id_recorder(
    db: DBService,
    events: EventService,
    store: Arc<MsgStore>,
    session_id: Uuid,
) -> tokio::task::JoinHandle<()> {
    use futures::StreamExt;
    // Subscribed before the task starts: nothing pushed meanwhile is missed.
    let mut log = store.subscribe_from(0);
    tokio::spawn(async move {
        let mut last: Option<String> = None;
        while let Some(delivery) = log.next().await {
            match delivery {
                events::Delivery::Entry(LogEntry::SessionId(id)) => {
                    if last.as_deref() != Some(id.as_str()) {
                        store_session_id(&db, &events, session_id, &id).await;
                        last = Some(id);
                    }
                }
                events::Delivery::Entry(LogEntry::Finished) => break,
                _ => {}
            }
        }
    })
}

async fn store_session_id(db: &DBService, events: &EventService, session_id: Uuid, external: &str) {
    match sqlx::query(
        "UPDATE task_sessions SET external_session_id = ?, updated_at = datetime('now') WHERE id = ?",
    )
    .bind(external)
    .bind(session_id)
    .execute(db.pool())
    .await
    {
        Ok(_) => events.session_changed(session_id).await,
        Err(err) => warn!(%session_id, error = %err, "failed to store the agent session id"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use executors::ProcessExit;

    fn crashed() -> RunOutcome {
        RunOutcome::Crashed {
            exit: ProcessExit {
                code: None,
                signal: Some("9".into()),
            },
        }
    }

    #[test]
    fn a_launched_run_runs_and_its_end_decides_its_phase() {
        use RunPhase::*;
        assert_eq!(
            transition(Pending, &RunInput::Launched(Vec::new())),
            Some(Running)
        );
        assert_eq!(
            transition(Running, &RunInput::Ended(RunOutcome::Succeeded)),
            Some(Completed)
        );
        assert_eq!(
            transition(
                Running,
                &RunInput::Ended(RunOutcome::Failed { reason: "x".into() })
            ),
            Some(Failed)
        );
        assert_eq!(
            transition(Running, &RunInput::Ended(RunOutcome::Cancelled)),
            Some(Cancelled)
        );
    }

    /// A process killed by a signal is a failure, never a completion.
    #[test]
    fn a_crash_fails_the_run() {
        assert_eq!(
            transition(RunPhase::Running, &RunInput::Ended(crashed())),
            Some(RunPhase::Failed)
        );
        assert_eq!(
            transition(RunPhase::Stopping, &RunInput::Ended(crashed())),
            Some(RunPhase::Failed)
        );
    }

    #[test]
    fn a_stop_request_stops_a_running_run_and_cancels_an_unlaunched_one() {
        use RunPhase::*;
        assert_eq!(
            transition(Running, &RunInput::StopRequested),
            Some(Stopping)
        );
        assert_eq!(transition(Stopping, &RunInput::StopRequested), None);
        assert_eq!(
            transition(Pending, &RunInput::StopRequested),
            Some(Cancelled)
        );
        assert_eq!(
            transition(Stopping, &RunInput::Ended(RunOutcome::Cancelled)),
            Some(Cancelled)
        );
    }

    #[test]
    fn terminal_phases_are_final() {
        use RunPhase::*;
        for phase in [Completed, Failed, Cancelled] {
            for input in [
                RunInput::Launched(Vec::new()),
                RunInput::StopRequested,
                RunInput::Ended(RunOutcome::Succeeded),
                RunInput::LaunchFailed,
                RunInput::Orphaned,
            ] {
                assert_eq!(transition(phase, &input), None, "{phase:?} {input:?}");
            }
        }
    }

    /// One map from a run's phase to its task's status: a stopped turn
    /// leaves the session idle (completed), never archived.
    #[test]
    fn a_tasks_status_follows_its_runs_phase() {
        assert_eq!(
            task_status_after(RunPhase::Completed),
            TaskStatus::Completed
        );
        assert_eq!(
            task_status_after(RunPhase::Cancelled),
            TaskStatus::Completed
        );
        assert_eq!(task_status_after(RunPhase::Failed), TaskStatus::Failed);
        assert_eq!(
            task_status_after(RunPhase::Stopping),
            TaskStatus::InProgress
        );
        assert_ne!(
            task_status_after(RunPhase::Cancelled),
            TaskStatus::Cancelled
        );
    }
}
