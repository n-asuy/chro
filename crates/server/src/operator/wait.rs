//! `GET /v1/sessions/:session/wait`: block until a session reaches a state.
//!
//! The answer is pushed, not polled: the wait re-evaluates the session when
//! one of its domain events arrives (its task, turns or queue changed) and
//! when an approval is raised or resolved. While
//! it waits it writes a blank line every [`KEEPALIVE`] so proxies and clients
//! keep the connection open; the final envelope follows the padding, which
//! JSON parsers skip as whitespace.

use std::{convert::Infallible, time::Duration};

use axum::{
    body::{Body, Bytes},
    extract::{Path, Query, State},
    http::{header::CONTENT_TYPE, HeaderValue},
    response::Response,
    Extension,
};
use db::models::{TaskRecord, TaskRun};
use futures::{FutureExt, StreamExt};
use serde::Deserialize;
use server_contract::operator::{
    api::{SessionState, SessionView, WaitFor, WaitOutcome, DEFAULT_WAIT_MS, MAX_WAIT_MS},
    Envelope, ErrorCode,
};
use tokio::{
    sync::{broadcast::error::RecvError, mpsc},
    time::{sleep_until, Instant, MissedTickBehavior},
};
use tokio_stream::wrappers::ReceiverStream;
use uuid::Uuid;

use super::{meta, selectors, views, Caller, V1Error};
use crate::AppState;

const KEEPALIVE: Duration = Duration::from_secs(15);

#[derive(Debug, Deserialize)]
pub(crate) struct WaitParams {
    #[serde(rename = "for")]
    condition: WaitFor,
    timeout_ms: Option<u64>,
}

/// The condition that holds for `view`, if it satisfies `wanted`.
fn holds(wanted: WaitFor, view: &SessionView) -> Option<WaitFor> {
    let idle = view.state == SessionState::Idle && view.queue.is_empty();
    let input = view.state == SessionState::AwaitingInput;
    match wanted {
        WaitFor::Idle if idle => Some(WaitFor::Idle),
        WaitFor::Input if input => Some(WaitFor::Input),
        WaitFor::Settled if idle => Some(WaitFor::Idle),
        WaitFor::Settled if input => Some(WaitFor::Input),
        _ => None,
    }
}

pub(crate) async fn wait(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(selector): Path<String>,
    Query(params): Query<WaitParams>,
) -> Result<Response, V1Error> {
    let task = selectors::session(state.pool(), caller, &selector).await?;
    let timeout = Duration::from_millis(
        params
            .timeout_ms
            .unwrap_or(DEFAULT_WAIT_MS)
            .min(MAX_WAIT_MS),
    );
    let deadline = Instant::now() + timeout;

    let (tx, rx) = mpsc::channel::<Result<Bytes, Infallible>>(4);
    tokio::spawn(async move {
        let envelope = match watch(&state, task.id, params.condition, deadline, &tx).await {
            Ok(outcome) => serde_json::to_vec(&Envelope::success(outcome, meta())),
            Err(err) => serde_json::to_vec(&Envelope::<()>::failure(*err.0, meta())),
        };
        if let Ok(body) = envelope {
            let _ = tx.send(Ok(Bytes::from(body))).await;
        }
    });

    let mut response = Response::new(Body::from_stream(ReceiverStream::new(rx)));
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    Ok(response)
}

async fn snapshot(state: &AppState, task_id: Uuid) -> Result<(SessionView, Option<Uuid>), V1Error> {
    let task = TaskRecord::get(state.pool(), task_id).await?;
    let view = views::session_view(state, &task).await?;
    let in_flight = TaskRun::list_by_task_id(state.pool(), task_id)
        .await?
        .into_iter()
        .find(views::is_in_flight)
        .map(|run| run.id);
    Ok((view, in_flight))
}

async fn watch(
    state: &AppState,
    task_id: Uuid,
    wanted: WaitFor,
    deadline: Instant,
    padding: &mpsc::Sender<Result<Bytes, Infallible>>,
) -> Result<WaitOutcome, V1Error> {
    // Subscribe before the first look, so a change between the look and the
    // subscription cannot be missed.
    let mut activity = state.runtime().events().session_activity(task_id);
    let mut approvals = state.runtime().approvals().subscribe();
    let mut keepalive = tokio::time::interval_at(Instant::now() + KEEPALIVE, KEEPALIVE);
    keepalive.set_missed_tick_behavior(MissedTickBehavior::Delay);

    loop {
        let (view, in_flight) = snapshot(state, task_id).await?;
        if let Some(reason) = holds(wanted, &view) {
            let approval = match (reason, in_flight) {
                (WaitFor::Input, Some(run_id)) => {
                    match state
                        .runtime()
                        .approvals()
                        .pending_request_for_run(run_id)
                        .await?
                    {
                        Some(request) => Some(
                            views::approval_view(
                                state,
                                &request.id,
                                Some(&request),
                                &approvals::ApprovalStatus::Pending,
                                None,
                            )
                            .await?,
                        ),
                        None => None,
                    }
                }
                _ => None,
            };
            return Ok(WaitOutcome {
                reason,
                session: view,
                approval,
            });
        }

        // Sleep until something that can change the answer happens.
        tokio::select! {
            _ = sleep_until(deadline) => {
                let handle = view.handle();
                return Err(V1Error::from(
                    server_contract::operator::ErrorBody::new(
                        ErrorCode::Timeout,
                        format!("session {handle} is still {} after the wait ran out", view.state.as_str()),
                    )
                    .with_next(format!("chro session wait {handle} --for {}", wanted.as_str()))
                    .with_data(serde_json::to_value(&view).unwrap_or_default()),
                ));
            }
            _ = keepalive.tick() => {
                if padding.send(Ok(Bytes::from_static(b"\n"))).await.is_err() {
                    // The caller hung up; nobody is left to answer.
                    return Err(V1Error::new(ErrorCode::Internal, "caller disconnected"));
                }
            }
            Some(()) = activity.next() => {
                // Coalesce a burst of changes into one look.
                while let Some(Some(())) = activity.next().now_or_never() {}
            }
            // A raised or resolved approval can move the session in and out
            // of awaiting input.
            Ok(_) | Err(RecvError::Lagged(_)) = approvals.recv() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{self, TestApp};
    use chrono::Utc;
    use server_contract::operator::api::ProjectView;

    /// Well under [`KEEPALIVE`]: an answer this fast came from an event, not
    /// from the keepalive's look.
    const WOKEN: Duration = Duration::from_secs(5);

    /// A session whose turn is in flight. Returns `(task_id, run_id)`.
    async fn session_with_a_turn(app: &TestApp) -> (Uuid, Uuid) {
        let project = app.project("wait").await;
        let task = app.task(&project, "wait").await;
        let run = TaskRun::new_local(task.id, None);
        run.insert(app.pool()).await.unwrap();
        app.state.runtime().events().run_created(run.id).await;
        (task.id, run.id)
    }

    /// Wait for `wanted` on the task, started and past its first look
    /// before this returns.
    async fn waiting(
        app: &TestApp,
        task_id: Uuid,
        wanted: WaitFor,
    ) -> tokio::task::JoinHandle<Result<WaitOutcome, V1Error>> {
        let state = app.state.clone();
        let handle = tokio::spawn(async move {
            let (padding, _keep) = mpsc::channel(1);
            let deadline = Instant::now() + Duration::from_secs(60);
            watch(&state, task_id, wanted, deadline, &padding).await
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!handle.is_finished(), "the condition must not hold yet");
        handle
    }

    async fn answer(wait: tokio::task::JoinHandle<Result<WaitOutcome, V1Error>>) -> WaitOutcome {
        match tokio::time::timeout(WOKEN, wait).await {
            Ok(Ok(Ok(outcome))) => outcome,
            Ok(Ok(Err(err))) => panic!("the wait failed: {err:?}"),
            Ok(Err(err)) => panic!("the wait panicked: {err}"),
            Err(_) => panic!("the wait was not woken by the change"),
        }
    }

    #[tokio::test]
    async fn the_end_of_the_turn_wakes_a_wait_for_idle() {
        let app = test_support::app().await;
        let (task_id, run_id) = session_with_a_turn(&app).await;
        let wait = waiting(&app, task_id, WaitFor::Idle).await;

        sqlx::query("UPDATE task_runs SET status = 'completed' WHERE id = ?")
            .bind(run_id)
            .execute(app.pool())
            .await
            .unwrap();
        app.state.runtime().events().run_changed(run_id).await;

        let outcome = answer(wait).await;
        assert_eq!(outcome.reason, WaitFor::Idle);
        assert!(outcome.approval.is_none());
    }

    #[tokio::test]
    async fn a_raised_approval_wakes_a_wait_for_input() {
        let app = test_support::app().await;
        let (task_id, run_id) = session_with_a_turn(&app).await;
        let wait = waiting(&app, task_id, WaitFor::Input).await;

        let request = app
            .state
            .runtime()
            .approvals()
            .create(approvals::CreateApprovalRequest {
                task_run_id: run_id,
                tool_name: "Bash".to_string(),
                tool_input: serde_json::json!({ "command": "ls" }),
            })
            .await
            .unwrap();

        let outcome = answer(wait).await;
        assert_eq!(outcome.reason, WaitFor::Input);
        assert_eq!(
            outcome.approval.map(|approval| approval.id),
            Some(request.id)
        );
    }

    fn view(state: SessionState, queued: usize) -> SessionView {
        SessionView {
            id: Uuid::nil(),
            slug: Some("s".into()),
            title: String::new(),
            project: ProjectView {
                id: Uuid::nil(),
                slug: None,
                name: String::new(),
                path: String::new(),
            },
            state,
            status: String::new(),
            agent: None,
            branch: None,
            worktree: None,
            delegated_workspace: None,
            note: None,
            summary: None,
            turn: None,
            queue: (0..queued)
                .map(|_| server_contract::operator::api::QueuedMessage {
                    id: Uuid::new_v4(),
                    prompt: String::new(),
                    created_at: Utc::now(),
                })
                .collect(),
            parent: None,
            children: Vec::new(),
            icon: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn idle_waits_for_the_queue_to_drain_too() {
        assert_eq!(
            holds(WaitFor::Idle, &view(SessionState::Idle, 0)),
            Some(WaitFor::Idle)
        );
        assert_eq!(holds(WaitFor::Idle, &view(SessionState::Idle, 1)), None);
        assert_eq!(holds(WaitFor::Idle, &view(SessionState::Running, 0)), None);
    }

    #[test]
    fn input_holds_only_while_suspended_on_an_answer() {
        assert_eq!(
            holds(WaitFor::Input, &view(SessionState::AwaitingInput, 0)),
            Some(WaitFor::Input)
        );
        assert_eq!(holds(WaitFor::Input, &view(SessionState::Idle, 0)), None);
    }

    #[test]
    fn settled_reports_which_condition_held() {
        assert_eq!(
            holds(WaitFor::Settled, &view(SessionState::Idle, 0)),
            Some(WaitFor::Idle)
        );
        assert_eq!(
            holds(WaitFor::Settled, &view(SessionState::AwaitingInput, 2)),
            Some(WaitFor::Input)
        );
        assert_eq!(
            holds(WaitFor::Settled, &view(SessionState::Running, 0)),
            None
        );
    }
}
