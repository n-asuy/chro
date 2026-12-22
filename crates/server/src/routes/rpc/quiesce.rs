//! Instance lifecycle control. The supervisor owns admission and settlement.
use axum::{extract::State, routing::post, Json, Router};
use server_contract::{QuiesceAcknowledgement, ResumeAcknowledgement};

use crate::{errors::ApiError, AppState};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/quiesce", post(quiesce))
        .route("/resume", post(resume))
}

async fn quiesce(State(state): State<AppState>) -> Result<Json<QuiesceAcknowledgement>, ApiError> {
    Ok(Json(state.runtime().quiesce().await?))
}

async fn resume(State(state): State<AppState>) -> Json<ResumeAcknowledgement> {
    Json(state.runtime().resume().await)
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    struct HeldRun(std::sync::Arc<tokio::sync::Notify>);

    impl local_runtime::RunDriver for HeldRun {
        fn drive<'a>(
            &'a self,
            _run: &'a local_runtime::RunContext,
        ) -> futures::future::BoxFuture<'a, local_runtime::RunEnd> {
            Box::pin(async move {
                self.0.notified().await;
                local_runtime::RunEnd::reported(executors::RunOutcome::Cancelled)
            })
        }
    }

    async fn hold(
        app: &crate::test_support::TestApp,
        run: &db::models::TaskRun,
    ) -> std::sync::Arc<tokio::sync::Notify> {
        let profile = db::models::AgentProfile::ensure_default_desktop_profile(app.pool())
            .await
            .unwrap();
        let mut session = db::models::TaskSession::new(run.task_id, profile, Some("turn".into()));
        session.task_run_id = Some(run.id);
        session.insert(app.pool()).await.unwrap();
        let cue = std::sync::Arc::new(tokio::sync::Notify::new());
        app.state
            .runtime()
            .start_run_with(
                local_runtime::ExecutionStartParams {
                    wake_reports: Vec::new(),
                    task_run_id: run.id,
                    executor_session_id: session.id,
                    prompt: "turn".into(),
                    workspace_path: app.dir.path().to_path_buf(),
                    resume_session_id: None,
                    fork_session: false,
                    session_title_request: None,
                },
                Box::new(HeldRun(cue.clone())),
            )
            .await
            .unwrap();
        cue
    }

    async fn control(app: &crate::test_support::TestApp, path: &str) -> serde_json::Value {
        let response = crate::routes::protected_routes()
            .with_state(app.state.clone())
            .oneshot(Request::post(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let bytes = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn quiesce_refuses_admission_until_resumed_and_counts_every_run() {
        use db::models::TaskRun;
        let app = crate::test_support::app().await;
        let project = app.project("quiesce").await;
        let task = app.task(&project, "turn").await;
        let first = TaskRun::new_local(task.id, None);
        let last = TaskRun::new_local(task.id, None);
        let runtime = app.state.runtime();
        runtime.register_run(&first).await.unwrap();
        runtime.register_run(&last).await.unwrap();
        let first_cue = hold(&app, &first).await;
        let last_cue = hold(&app, &last).await;
        let busy = control(&app, "/rpc/quiesce").await;
        assert_eq!(busy["running_runs"], 2);
        let refused = TaskRun::new_local(task.id, None);
        assert!(runtime.register_run(&refused).await.is_err());
        assert!(TaskRun::find_by_id(app.pool(), refused.id)
            .await
            .unwrap()
            .is_none());
        let first_ended = runtime.stop_run(first.id).await.unwrap();
        assert_eq!(
            control(&app, "/rpc/quiesce").await["running_runs"],
            2,
            "stopping is still busy"
        );
        first_cue.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(10), first_ended)
            .await
            .unwrap();
        assert_eq!(control(&app, "/rpc/quiesce").await["running_runs"], 1);
        let last_ended = runtime.stop_run(last.id).await.unwrap();
        last_cue.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(10), last_ended)
            .await
            .unwrap();
        let settled = control(&app, "/rpc/quiesce").await;
        assert_eq!(settled["running_runs"], 0);
        assert_eq!(settled["generation"], busy["generation"]);
        assert!(settled["generation"].as_u64().unwrap() > 0);
        assert_eq!(control(&app, "/rpc/quiesce").await, settled);
        control(&app, "/rpc/resume").await;
        runtime.register_run(&refused).await.unwrap();
        let next = control(&app, "/rpc/quiesce").await;
        assert!(next["generation"].as_u64() > settled["generation"].as_u64());
        runtime.stop_run(refused.id).await.unwrap().await;
    }

    #[tokio::test]
    async fn instance_ops_observes_real_server_settlement_and_resume() {
        use instance_ops::{
            quiesce::{QuiesceOutcome, QuiesceRequest},
            QuiesceState, Quiesced,
        };
        let app = crate::test_support::app().await;
        let project = app.project("ops").await;
        let task = app.task(&project, "ops turn").await;
        let run = db::models::TaskRun::new_local(task.id, None);
        app.state.runtime().register_run(&run).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = crate::routes::protected_routes().with_state(app.state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let request = QuiesceRequest::new(format!("http://{address}"));
        let held = Quiesced::new();
        assert_eq!(
            request.run(&held).await,
            QuiesceOutcome::Busy { running_runs: 1 }
        );
        assert_eq!(held.state(), QuiesceState::Busy { running_runs: 1 });
        app.state.runtime().stop_run(run.id).await.unwrap().await;
        assert!(request.run(&held).await.safe_to_stop());
        assert_eq!(held.state(), QuiesceState::Settled);
        assert!(request.resume(&held).await);
        assert_eq!(held.state(), QuiesceState::Running);
        let next = db::models::TaskRun::new_local(task.id, None);
        app.state.runtime().register_run(&next).await.unwrap();
        app.state.runtime().stop_run(next.id).await.unwrap().await;
        server.abort();
    }

    #[tokio::test]
    async fn quiesce_and_resume_are_registered() {
        let app = crate::test_support::app().await;
        for path in ["/rpc/quiesce", "/rpc/resume"] {
            let response = crate::routes::protected_routes()
                .with_state(app.state.clone())
                .oneshot(Request::post(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
        }
    }
}
