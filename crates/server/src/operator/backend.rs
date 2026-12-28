//! Backend status is readable by sessions. Only the user may read logs
//! or affect the lifetime of this process.
use axum::{
    extract::{Query, State},
    Extension,
};
use serde::Deserialize;
use server_contract::operator::{
    api::{BackendDrainView, BackendLogsView, BackendStatusView, BackendStopView},
    ErrorCode, CONTRACT_REV,
};

use super::{Caller, V1Error, V1Result, V1};
use crate::{server_log, AppState};

fn user(caller: Caller) -> Result<(), V1Error> {
    if caller != Caller::User {
        return Err(V1Error::new(
            ErrorCode::Forbidden,
            "requires the backend owner's token",
        ));
    }
    Ok(())
}

pub(super) async fn status(State(state): State<AppState>) -> V1Result<BackendStatusView> {
    let identity = state.identity();
    let running_turns = state.running_turns().await?;
    let draining = state.backend.draining();
    Ok(V1(BackendStatusView {
        status: if draining { "draining" } else { "running" }.into(),
        version: env!("CARGO_PKG_VERSION").into(),
        contract_rev: CONTRACT_REV.into(),
        runtime_id: identity.runtime_id.clone(),
        pid: identity.pid,
        url: identity.url.clone(),
        started_at: identity.started_at,
        uptime_seconds: identity.started.elapsed().as_secs(),
        running_turns,
        draining,
        connected_clients: state.connected_clients(),
        db_path: identity.db_path.display().to_string(),
        log_path: identity.log_path().display().to_string(),
    }))
}

pub(super) async fn drain(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> V1Result<BackendDrainView> {
    user(caller)?;
    Ok(V1(BackendDrainView {
        status: "draining".into(),
        running_turns: state.drain_backend().await?,
        draining: true,
    }))
}

pub(super) async fn stop(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> V1Result<BackendStopView> {
    user(caller)?;
    // Continue interrupting drivers if the caller disconnects mid-request.
    let interrupted_turns = tokio::spawn(async move { state.stop_backend().await })
        .await
        .map_err(|err| V1Error::new(ErrorCode::Internal, err.to_string()))??;
    Ok(V1(BackendStopView {
        status: "stopping".into(),
        interrupted_turns,
    }))
}

#[derive(Deserialize)]
pub(super) struct LogsQuery {
    lines: Option<usize>,
}

pub(super) async fn logs(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<LogsQuery>,
) -> V1Result<BackendLogsView> {
    user(caller)?;
    let path = state.identity().log_path();
    let log_path = path.display().to_string();
    let count = query.lines.unwrap_or(200).min(2000);
    let lines = tokio::task::spawn_blocking(move || server_log::tail(&path, count))
        .await
        .map_err(|err| V1Error::new(ErrorCode::Internal, err.to_string()))?
        .map_err(|err| V1Error::new(ErrorCode::Internal, err.to_string()))?;
    Ok(V1(BackendLogsView { log_path, lines }))
}

#[cfg(test)]
mod tests {
    use crate::test_support::{app, hold};
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use db::models::TaskRun;
    use server_contract::operator::{routes::HEADER_CONTRACT_REV, CONTRACT_REV};
    use tower::ServiceExt;

    #[tokio::test]
    async fn log_tail_defaults_to_200_and_caps_at_2000() {
        let app = app().await;
        let path = app.state.identity().log_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "line\n".repeat(2001)).unwrap();
        for (lines, expected) in [(None, 200), (Some(5000), 2000), (Some(0), 0)] {
            let logs = super::logs(
                axum::extract::State(app.state.clone()),
                axum::Extension(super::Caller::User),
                axum::extract::Query(super::LogsQuery { lines }),
            )
            .await
            .unwrap();
            assert_eq!(logs.0.lines.len(), expected);
        }
    }

    #[tokio::test]
    async fn stop_signals_the_driver_and_waits_for_its_final_write() {
        let app = app().await;
        let project = app.project("stop").await;
        let run = TaskRun::new_local(app.task(&project, "stop").await.id, None);
        app.state.runtime().register_run(&run).await.unwrap();
        let done = hold(&app, &run).await;
        assert_eq!(app.state.stop_backend().await.unwrap(), 1);
        assert_eq!(app.state.running_turns().await.unwrap(), 1);
        done.notify_one();
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            app.state.wait_for_drain(),
        )
        .await
        .unwrap();
        assert_eq!(
            TaskRun::get(app.pool(), run.id).await.unwrap().status,
            db::types::RunStatus::Cancelled
        );
    }

    #[tokio::test]
    async fn agent_cannot_drain_stop_or_read_logs() {
        let app = app().await;
        let project = app.project("private").await;
        let task = app.task(&project, "agent").await;
        let token = app
            .state
            .runtime()
            .session_tokens()
            .issue(task.id, uuid::Uuid::new_v4());
        let router = crate::routes::api_router(app.state.clone());
        for (method, path) in [("POST", "drain"), ("POST", "stop"), ("GET", "logs")] {
            let request = Request::builder()
                .method(method)
                .uri(format!("/v1/backend/{path}"))
                .header(HEADER_CONTRACT_REV, CONTRACT_REV)
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
        }
        assert!(!app.state.backend.draining());
    }

    #[tokio::test]
    async fn drain_admits_another_turn_and_waits_for_both_drivers_to_finish() {
        use std::time::Duration;
        let app = app().await;
        let project = app.project("drain").await;
        let first = TaskRun::new_local(app.task(&project, "first").await.id, None);
        let second = TaskRun::new_local(app.task(&project, "second").await.id, None);
        let state = &app.state;
        state.runtime().register_run(&first).await.unwrap();
        let first_done = hold(&app, &first).await;
        assert_eq!(state.drain_backend().await.unwrap(), 1);
        let waiting = tokio::spawn({
            let state = state.clone();
            async move { state.wait_for_drain().await }
        });
        state.runtime().register_run(&second).await.unwrap();
        let second_done = hold(&app, &second).await;
        assert_eq!(state.drain_backend().await.unwrap(), 2);
        first_done.notify_one();
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut changes = state.runtime().events().subscribe_runs();
            while state.running_turns().await.unwrap() != 1 {
                changes.recv().await.unwrap();
            }
        })
        .await
        .unwrap();
        assert!(!waiting.is_finished());
        second_done.notify_one();
        tokio::time::timeout(Duration::from_secs(10), waiting)
            .await
            .unwrap()
            .unwrap();
        for run in [first, second] {
            assert_eq!(
                TaskRun::get(app.pool(), run.id).await.unwrap().status,
                db::types::RunStatus::Completed
            );
        }
    }
}
