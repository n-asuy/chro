//! A turn on a remote host: the run is started through the host's agent API,
//! its event stream is stored as the run's log, approvals are mirrored into
//! the approvals service and answered back, and Stop stops the host's run.
//!
//! When the stream ends without the run's end, the turn resumes it after the
//! last event it delivered, with backoff; a Reconnect from the desktop tries
//! at once. Once the host has dropped the run's events, the turn follows the
//! run's status instead. A host that stays unreachable past the lease fails
//! the turn.

use anyhow::anyhow;
use tracing::warn;

use super::{
    run_log::RunLog,
    supervisor::{RunContext, RunDriver, RunEnd},
    *,
};
use crate::remote_host::{
    hermes_api::{ApiError, ApprovalAnswer, ApprovalChoice, HermesApi, StartRun, StreamEvent},
    RemoteHostRecord, RemoteTurnTiming,
};
use chrono::{DateTime, Utc};
use executors::executors::hermes_api::{self as log_dialect, RunEvent};
use executors::RunOutcome;
use futures::stream::BoxStream;
use server_contract::RemoteHostId;
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// What the desktop can see of a running remote turn, and how it asks for an
/// immediate poll.
#[derive(Default)]
pub(crate) struct RemoteTurnLink {
    disconnected_since: std::sync::Mutex<Option<DateTime<Utc>>>,
    poll_now: Notify,
}

impl RemoteTurnLink {
    fn set_disconnected(&self, since: Option<DateTime<Utc>>) {
        *self
            .disconnected_since
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = since;
    }

    pub(crate) fn disconnected_since(&self) -> Option<DateTime<Utc>> {
        *self
            .disconnected_since
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }
}

/// How the turn ended.
type TurnEnd = anyhow::Result<RunOutcome>;

fn outcome(event: &RunEvent) -> RunOutcome {
    match event {
        RunEvent::RunCompleted { .. } => RunOutcome::Succeeded,
        RunEvent::RunCancelled => RunOutcome::Cancelled,
        RunEvent::RunFailed { error } => RunOutcome::Failed {
            reason: error
                .clone()
                .unwrap_or_else(|| "The run failed on the remote host.".to_string()),
        },
        _ => RunOutcome::Failed {
            reason: "The remote host ended the run without saying how.".to_string(),
        },
    }
}

/// A turn run by the agent of a remote host.
pub(crate) struct RemoteHostDriver {
    container: LocalContainerService,
    host: RemoteHostId,
}

impl RemoteHostDriver {
    pub(crate) fn new(container: LocalContainerService, host: RemoteHostId) -> Self {
        Self { container, host }
    }
}

impl RunDriver for RemoteHostDriver {
    fn drive<'a>(&'a self, run: &'a RunContext) -> futures::future::BoxFuture<'a, RunEnd> {
        Box::pin(self.drive_turn(run))
    }
}

impl RemoteHostDriver {
    async fn drive_turn(&self, run: &RunContext) -> RunEnd {
        let container = &self.container;
        let run_id = run.run_id();
        run.log
            .record(LogEntry::UserPrompt(run.params.prompt.clone()))
            .await;
        let link = Arc::new(RemoteTurnLink::default());
        container
            .remote_turns
            .write()
            .await
            .insert(run_id, link.clone());
        let result = container
            .remote_host_turn(&run.params, self.host, &run.log, &link, &run.stop)
            .await;
        container.remote_turns.write().await.remove(&run_id);
        match result {
            Ok(outcome) => RunEnd::reported(outcome),
            Err(error) => {
                // Written in the host's dialect, so the conversation shows it
                // live and on replay.
                run.log
                    .record(LogEntry::Stdout(log_dialect::failure_line(
                        &error.to_string(),
                    )))
                    .await;
                RunEnd::reported(RunOutcome::Failed {
                    reason: error.to_string(),
                })
            }
        }
    }
}

impl LocalContainerService {
    async fn remote_host_turn(
        &self,
        params: &ExecutionStartParams,
        host_id: RemoteHostId,
        log: &RunLog,
        link: &RemoteTurnLink,
        stop: &CancellationToken,
    ) -> TurnEnd {
        let hosts = self.remote_hosts();
        let host: RemoteHostRecord = hosts
            .get(host_id)?
            .ok_or_else(|| anyhow!("The remote host was removed"))?;
        if !host.enabled {
            return Err(anyhow!("{} is turned off in Settings", host.name));
        }
        let api = hosts.connect(&host).await?;
        let timing = hosts.timing();
        let run = TaskRun::get(self.db.pool(), params.task_run_id).await?;
        let start = StartRun {
            input: params.prompt.clone(),
            session_id: run.task_id.to_string(),
        };
        // The run's id keys the start: a start sent again starts no second run.
        let idempotency_key = run.id.to_string();
        let remote_id = tokio::select! {
            started = api.start_run(&start, &idempotency_key) => started?,
            () = stop.cancelled() => return Ok(RunOutcome::Cancelled),
        };
        sqlx::query("UPDATE task_runs SET executor_job_id = ? WHERE id = ?")
            .bind(&remote_id)
            .bind(run.id)
            .execute(self.db.pool())
            .await?;
        self.events.run_changed(run.id).await;
        // The host's conversation key: a follow-up resumes this session.
        log.record(LogEntry::SessionId(start.session_id.clone()))
            .await;

        let turn = RemoteTurn {
            api: &api,
            host: &host,
            remote_id: &remote_id,
            run: &run,
            timing: &timing,
            log,
            link,
        };
        self.follow_run(&turn, stop).await
    }

    /// Follows the run's events until it ends. A stream that ends first is
    /// resumed after the last event it delivered; once the host has dropped
    /// the run's events, the run's status is followed instead.
    async fn follow_run(&self, turn: &RemoteTurn<'_>, stop: &CancellationToken) -> TurnEnd {
        let timing = turn.timing;
        let mut last_event: Option<String> = None;
        let mut wait = timing.first_retry;
        let mut last_answer = Instant::now();
        loop {
            let opened = tokio::select! {
                opened = turn.api.events(turn.remote_id, last_event.as_deref()) => opened,
                () = stop.cancelled() => {
                    stop_remote(turn.api, turn.remote_id, turn.log).await;
                    return Ok(RunOutcome::Cancelled);
                }
            };
            match opened {
                Ok(events) => {
                    turn.link.set_disconnected(None);
                    last_answer = Instant::now();
                    wait = timing.first_retry;
                    if let Some(end) = self
                        .read_events(turn, events, &mut last_event, stop)
                        .await?
                    {
                        return Ok(end);
                    }
                }
                Err(ApiError::NotFound) => return self.poll_until_end(turn, stop).await,
                Err(error) if error.is_transient() => {
                    if last_answer.elapsed() >= timing.lease {
                        return Err(unreachable_past_lease(turn));
                    }
                    wait = (wait * 2).min(timing.max_retry);
                }
                Err(error) => return Err(error.into()),
            }
            if turn.link.disconnected_since().is_none() {
                turn.link.set_disconnected(Some(Utc::now()));
            }
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = turn.link.poll_now.notified() => wait = timing.first_retry,
                () = stop.cancelled() => {
                    stop_remote(turn.api, turn.remote_id, turn.log).await;
                    return Ok(RunOutcome::Cancelled);
                }
            }
        }
    }

    /// Reads one event stream into the log, remembering the last event's id.
    /// `Some(end)` when the run ended or was stopped; `None` when the stream
    /// ended first.
    async fn read_events(
        &self,
        turn: &RemoteTurn<'_>,
        mut events: BoxStream<'static, Result<StreamEvent, ApiError>>,
        last_event: &mut Option<String>,
        stop: &CancellationToken,
    ) -> anyhow::Result<Option<RunOutcome>> {
        loop {
            let item = tokio::select! {
                item = events.next() => item,
                () = stop.cancelled() => {
                    stop_remote(turn.api, turn.remote_id, turn.log).await;
                    return Ok(Some(RunOutcome::Cancelled));
                }
            };
            let Some(Ok(event)) = item else {
                return Ok(None);
            };
            if event.id.is_some() {
                last_event.clone_from(&event.id);
            }
            turn.log.record(LogEntry::Stdout(event.data.clone())).await;
            match RunEvent::parse(&event.data) {
                Some(RunEvent::ApprovalRequest {
                    command,
                    description,
                    prompt_id,
                    request_id,
                    execution_generation,
                }) => {
                    let answer_to = AnswerTo {
                        request_id: prompt_id.or(request_id),
                        execution_generation,
                    };
                    self.mirror_approval(turn, approval_input(command, description), answer_to)
                        .await?;
                }
                Some(event) if event.is_terminal() => return Ok(Some(outcome(&event))),
                _ => {}
            }
        }
    }

    /// Polls the run's status until it ends, the person stops it, or the
    /// host stays unreachable past the lease. Polls at once: the caller has
    /// just waited.
    async fn poll_until_end(&self, turn: &RemoteTurn<'_>, stop: &CancellationToken) -> TurnEnd {
        let timing = turn.timing;
        let mut wait = timing.first_retry;
        let mut last_answer = Instant::now();
        loop {
            match turn.api.run_status(turn.remote_id).await {
                Ok(status) => {
                    last_answer = Instant::now();
                    wait = timing.first_retry;
                    if let Some(line) = log_dialect::terminal_line(&status) {
                        let end = RunEvent::parse(&line).map(|event| outcome(&event));
                        turn.log.record(LogEntry::Stdout(line)).await;
                        turn.link.set_disconnected(None);
                        return Ok(end.unwrap_or(RunOutcome::Failed {
                            reason: "The remote host reported an unknown end.".to_string(),
                        }));
                    }
                }
                Err(error) if error.is_transient() => {
                    if last_answer.elapsed() >= timing.lease {
                        return Err(unreachable_past_lease(turn));
                    }
                    wait = (wait * 2).min(timing.max_retry);
                }
                Err(error) => return Err(error.into()),
            }
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = turn.link.poll_now.notified() => wait = timing.first_retry,
                () = stop.cancelled() => {
                    stop_remote(turn.api, turn.remote_id, turn.log).await;
                    return Ok(RunOutcome::Cancelled);
                }
            }
        }
    }

    /// Mirrors the host's approval request into the approvals service, so the
    /// approval card and the delegation early-wake work as for a local run,
    /// and posts the answer back as `once` or `deny`, naming the request.
    async fn mirror_approval(
        &self,
        turn: &RemoteTurn<'_>,
        tool_input: serde_json::Value,
        answer_to: AnswerTo,
    ) -> anyhow::Result<()> {
        const TOOL: &str = "terminal";
        let run_id = turn.run.id;
        let request = approvals::ApprovalRequest::new(approvals::CreateApprovalRequest {
            task_run_id: run_id,
            tool_name: TOOL.to_string(),
            tool_input,
        });
        let (_, waiter) = self.approvals.forward_with_waiter(request).await?;
        let api = turn.api.clone();
        let remote_id = turn.remote_id.to_string();
        let logs = turn.log.clone();
        tokio::spawn(async move {
            let Ok(answer) = waiter.await else {
                return;
            };
            let answer = ApprovalAnswer {
                choice: match answer.status {
                    approvals::ApprovalStatus::Approved => ApprovalChoice::Once,
                    _ => ApprovalChoice::Deny,
                },
                request_id: answer_to.request_id,
                execution_generation: answer_to.execution_generation,
            };
            if let Err(error) = api.answer_approval(&remote_id, &answer).await {
                // The run already ended there when it no longer waits.
                if !matches!(error, ApiError::NotFound) {
                    logs.record(LogEntry::Stderr(format!(
                        "Could not send the approval to the remote host: {error}"
                    )))
                    .await;
                    warn!(%error, "could not deliver a remote host approval");
                }
            }
        });
        Ok(())
    }

    /// What the desktop shows for a running remote turn, `None` when the run
    /// is not a running remote turn.
    pub async fn remote_turn_link(&self, run_id: Uuid) -> Option<Arc<RemoteTurnLink>> {
        self.remote_turns.read().await.get(&run_id).cloned()
    }

    /// Polls a disconnected remote turn's host now. `false` when the run is
    /// not a running remote turn.
    pub async fn reconnect_remote_turn(&self, run_id: Uuid) -> bool {
        match self.remote_turn_link(run_id).await {
            Some(link) => {
                link.poll_now.notify_one();
                true
            }
            None => false,
        }
    }
}

/// One remote turn in progress: the connection, the host's run, and where
/// its log and link go.
struct RemoteTurn<'a> {
    api: &'a HermesApi,
    host: &'a RemoteHostRecord,
    remote_id: &'a str,
    run: &'a TaskRun,
    timing: &'a RemoteTurnTiming,
    log: &'a RunLog,
    link: &'a RemoteTurnLink,
}

/// What an approval answer must name: the request and the execution it was
/// raised in, when the host's request named them.
struct AnswerTo {
    request_id: Option<String>,
    execution_generation: Option<i64>,
}

fn unreachable_past_lease(turn: &RemoteTurn<'_>) -> anyhow::Error {
    anyhow!(
        "Cannot reconnect to {}: it has not answered for {}",
        turn.host.name,
        describe(turn.timing.lease)
    )
}

/// Stops the host's run. A host that already finished it, or cannot be
/// reached, leaves nothing to stop here: the turn ends as cancelled.
async fn stop_remote(api: &HermesApi, remote_id: &str, log: &RunLog) {
    if let Err(error) = api.stop(remote_id).await {
        if !matches!(error, ApiError::NotFound) {
            log.record(LogEntry::Stderr(format!(
                "Could not stop the run on the remote host: {error}"
            )))
            .await;
        }
    }
}

fn describe(duration: Duration) -> String {
    let seconds = duration.as_secs();
    match seconds {
        0 => format!("{} ms", duration.as_millis()),
        s if s % 3600 == 0 => format!("{} h", s / 3600),
        s if s % 60 == 0 => format!("{} min", s / 60),
        s => format!("{s} s"),
    }
}

/// The approval's tool input: the command and the host's reason, leaving out
/// what the host did not send.
fn approval_input(command: Option<String>, description: Option<String>) -> serde_json::Value {
    let fields = [("command", command), ("description", description)]
        .into_iter()
        .filter_map(|(key, value)| Some((key.to_owned(), serde_json::Value::String(value?))));
    serde_json::Value::Object(fields.collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::approval_input;

    #[test]
    fn approval_input_leaves_out_what_the_host_did_not_send() {
        assert_eq!(
            approval_input(Some("df -h".into()), Some("disk".into())),
            json!({"command": "df -h", "description": "disk"})
        );
        assert_eq!(
            approval_input(Some("df -h".into()), None),
            json!({"command": "df -h"})
        );
    }
}
