//! A turn on a remote host: the run is started through the host's agent API,
//! its event stream is stored as the run's log, approvals are mirrored into
//! the approvals service and answered back, and Stop stops the host's run.
//!
//! When the stream ends without the run's end, the turn resumes it after the
//! last event it delivered, with backoff; a Reconnect from the desktop tries
//! at once. Once the host has dropped the run's events, the turn follows the
//! run's status instead. A host that stays unreachable past the lease fails
//! the turn.

use super::*;
use crate::remote_host::{
    hermes_api::{ApiError, ApprovalAnswer, ApprovalChoice, HermesApi, StartRun, StreamEvent},
    RemoteHostRecord, RemoteTurnTiming,
};
use chrono::{DateTime, Utc};
use executors::executors::hermes_api::{self as log_dialect, RunEvent};
use futures::stream::BoxStream;
use server_contract::RemoteHostId;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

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

/// How the turn ended: an exit code as `mark_run_completion` reads it.
type TurnEnd = anyhow::Result<Option<i32>>;

fn exit_code(event: &RunEvent) -> Option<i32> {
    match event {
        RunEvent::RunCompleted { .. } => Some(0),
        RunEvent::RunCancelled => None,
        _ => Some(1),
    }
}

impl LocalContainerService {
    pub(super) async fn run_remote_host_execution(
        &self,
        params: ExecutionStartParams,
        host: RemoteHostId,
        events_tx: broadcast::Sender<ExecutionEvent>,
        mut cancel: oneshot::Receiver<()>,
        store: Arc<MsgStore>,
    ) -> Result<(), ContainerError> {
        let run_id = params.task_run_id;
        log_dialect::normalize_logs(store.clone());
        let persist = spawn_log_persistence_task(
            self.logs_dir.clone(),
            run_id,
            store.clone(),
            self.db.pool().clone(),
            params.executor_session_id,
        );
        store.push(LogEntry::UserPrompt(params.prompt.clone()));
        let link = Arc::new(RemoteTurnLink::default());
        self.remote_turns.write().await.insert(run_id, link.clone());
        let result = self
            .remote_host_turn(&params, host, &store, &link, &mut cancel)
            .await;
        self.remote_turns.write().await.remove(&run_id);
        let code = match &result {
            Ok(code) => *code,
            Err(error) => {
                store.push(LogEntry::Stdout(log_dialect::failure_line(
                    &error.to_string(),
                )));
                Some(1)
            }
        };
        // The host's run is over; nothing can answer what it asked.
        for pending in self
            .approvals
            .pending()
            .await
            .into_iter()
            .filter(|approval| approval.task_run_id == run_id)
        {
            let _ = self
                .approvals
                .respond(
                    &pending.approval_id,
                    approvals::ApprovalResponse {
                        status: approvals::ApprovalStatus::TimedOut,
                        answers: None,
                        responded_by: approvals::ApprovalActor::User,
                    },
                )
                .await;
        }
        store.push(LogEntry::Finished);
        let _ = persist.await;
        let _ = events_tx.send(ExecutionEvent::Exit {
            id: run_id,
            code,
            signal: None,
        });
        self.mark_run_completion(run_id, code).await?;
        self.drop_execution_registry(run_id).await;
        self.notify_run_finished(run_id).await;
        result.map(|_| ()).map_err(ContainerError::from)
    }

    async fn remote_host_turn(
        &self,
        params: &ExecutionStartParams,
        host_id: RemoteHostId,
        store: &Arc<MsgStore>,
        link: &RemoteTurnLink,
        cancel: &mut oneshot::Receiver<()>,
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
            _ = &mut *cancel => return Ok(None),
        };
        sqlx::query("UPDATE task_runs SET executor_job_id = ? WHERE id = ?")
            .bind(&remote_id)
            .bind(run.id)
            .execute(self.db.pool())
            .await?;
        // The host's conversation key: a follow-up resumes this session.
        store.push(LogEntry::SessionId(start.session_id.clone()));

        let turn = RemoteTurn {
            api: &api,
            host: &host,
            remote_id: &remote_id,
            run: &run,
            timing: &timing,
            store,
            link,
        };
        self.follow_run(&turn, cancel).await
    }

    /// Follows the run's events until it ends. A stream that ends first is
    /// resumed after the last event it delivered; once the host has dropped
    /// the run's events, the run's status is followed instead.
    async fn follow_run(
        &self,
        turn: &RemoteTurn<'_>,
        cancel: &mut oneshot::Receiver<()>,
    ) -> TurnEnd {
        let timing = turn.timing;
        let mut last_event: Option<String> = None;
        let mut wait = timing.first_retry;
        let mut last_answer = Instant::now();
        loop {
            let opened = tokio::select! {
                opened = turn.api.events(turn.remote_id, last_event.as_deref()) => opened,
                _ = &mut *cancel => {
                    stop(turn.api, turn.remote_id, turn.store).await;
                    return Ok(None);
                }
            };
            match opened {
                Ok(events) => {
                    turn.link.set_disconnected(None);
                    last_answer = Instant::now();
                    wait = timing.first_retry;
                    if let Some(end) = self
                        .read_events(turn, events, &mut last_event, cancel)
                        .await?
                    {
                        return Ok(end);
                    }
                }
                Err(ApiError::NotFound) => return self.poll_until_end(turn, cancel).await,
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
                _ = &mut *cancel => {
                    stop(turn.api, turn.remote_id, turn.store).await;
                    return Ok(None);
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
        cancel: &mut oneshot::Receiver<()>,
    ) -> anyhow::Result<Option<Option<i32>>> {
        loop {
            let item = tokio::select! {
                item = events.next() => item,
                _ = &mut *cancel => {
                    stop(turn.api, turn.remote_id, turn.store).await;
                    return Ok(Some(None));
                }
            };
            let Some(Ok(event)) = item else {
                return Ok(None);
            };
            if event.id.is_some() {
                last_event.clone_from(&event.id);
            }
            turn.store.push(LogEntry::Stdout(event.data.clone()));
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
                Some(event) if event.is_terminal() => return Ok(Some(exit_code(&event))),
                _ => {}
            }
        }
    }

    /// Polls the run's status until it ends, the person stops it, or the
    /// host stays unreachable past the lease. Polls at once: the caller has
    /// just waited.
    async fn poll_until_end(
        &self,
        turn: &RemoteTurn<'_>,
        cancel: &mut oneshot::Receiver<()>,
    ) -> TurnEnd {
        let timing = turn.timing;
        let mut wait = timing.first_retry;
        let mut last_answer = Instant::now();
        loop {
            match turn.api.run_status(turn.remote_id).await {
                Ok(status) => {
                    last_answer = Instant::now();
                    wait = timing.first_retry;
                    if let Some(line) = log_dialect::terminal_line(&status) {
                        let end = RunEvent::parse(&line).map(|event| exit_code(&event));
                        turn.store.push(LogEntry::Stdout(line));
                        turn.link.set_disconnected(None);
                        return Ok(end.unwrap_or(Some(1)));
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
                _ = &mut *cancel => {
                    stop(turn.api, turn.remote_id, turn.store).await;
                    return Ok(None);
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
        let (request, waiter) = self.approvals.forward_with_waiter(request).await?;
        if let Some(hook) = self.approval_pending_hook.read().await.clone() {
            hook(run_id, request.id.clone(), TOOL.to_string());
        }
        let api = turn.api.clone();
        let remote_id = turn.remote_id.to_string();
        let logs = turn.store.clone();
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
                    logs.push(LogEntry::Stderr(format!(
                        "Could not send the approval to the remote host: {error}"
                    )));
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
    store: &'a Arc<MsgStore>,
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
async fn stop(api: &HermesApi, remote_id: &str, store: &Arc<MsgStore>) {
    if let Err(error) = api.stop(remote_id).await {
        if !matches!(error, ApiError::NotFound) {
            store.push(LogEntry::Stderr(format!(
                "Could not stop the run on the remote host: {error}"
            )));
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
