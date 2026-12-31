//! Instance lifecycle control. The supervisor owns admission and settlement.
use axum::{extract::State, routing::post, Json, Router};
use server_contract::{QuiesceAcknowledgement, ResumeAcknowledgement};

use crate::{errors::ApiError, AppState};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/quiesce", post(quiesce))
        .route("/resume", post(resume))
}

async fn quiesce(
    State(state): State<AppState>,
    guest: Option<axum::Extension<crate::GuestActivity>>,
) -> Result<Json<QuiesceAcknowledgement>, ApiError> {
    let transfers = guest.map_or(0, |guest| guest.pause());
    let mut ack = state.pause_instance().await?;
    ack.active_sign_ins = state.agent_sign_ins.active_count().await;
    ack.active_connections = state.connected_clients().saturating_add(transfers);
    Ok(Json(ack))
}

async fn resume(
    State(state): State<AppState>,
    guest: Option<axum::Extension<crate::GuestActivity>>,
) -> Json<ResumeAcknowledgement> {
    let ack = state.resume_instance().await;
    if let Some(guest) = guest.filter(|_| ack.accepting_turns) {
        guest.resume();
    }
    Json(ack)
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    use crate::test_support::hold;

    #[test]
    fn idle_requires_thirty_continuous_minutes_across_the_guest() {
        use crate::{guest_work, GuestActivity};
        use axum::http::Method;
        use std::time::{Duration, Instant};
        let activity = GuestActivity::new();
        let start = Instant::now();
        let timeout = Duration::from_secs(1800);
        let mut idle = activity.0.lock().unwrap();
        idle.since = start;
        assert!(!idle.observe(start + timeout - Duration::from_millis(1), 0, 0, 0));
        assert!(idle.observe(start + timeout, 0, 0, 0));
        let mut now = start;
        for (turns, sign_ins, clients) in [(2, 0, 0), (0, 1, 0), (0, 0, 1)] {
            now += timeout;
            assert!(!idle.observe(now, turns, sign_ins, clients));
            assert!(!idle.observe(now + Duration::from_secs(1799), 0, 0, 0));
            assert!(idle.observe(now + timeout, 0, 0, 0));
        }
        drop(idle);
        let transfer = activity.admit().unwrap();
        assert!(!activity.0.lock().unwrap().observe(now + timeout, 0, 0, 0));
        assert_eq!(activity.pause(), 1);
        assert!(activity.admit().is_err());
        drop(transfer);
        assert_eq!(activity.pause(), 0);
        activity.resume();
        assert!(!activity.0.lock().unwrap().observe(Instant::now(), 0, 0, 0));
        for path in [
            "/health",
            "/rpc/cloud/vm",
            "/rpc/agent-sign-in",
            "/rpc/cloud/runs/id/snapshot",
        ] {
            assert!(!guest_work(&Method::GET, path));
        }
        assert!(guest_work(&Method::GET, "/git/id/info/refs"));
        assert!(guest_work(
            &Method::POST,
            "/rpc/cloud/repositories/id/start"
        ));
        assert!(guest_work(
            &Method::GET,
            "/rpc/cloud/sessions/id/agent-session"
        ));
    }

    #[tokio::test]
    async fn idle_notice_requires_a_complete_guest_and_retries_until_accepted() {
        use crate::{GuestActivity, IdleNotifier};
        use axum::{http::HeaderMap, routing::post, Json, Router};
        use std::time::{Duration, Instant};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let config = |key: &str| match key {
            "CHRO_CLOUD_INSTANCE_ID" => Some("ins_guest".to_owned()),
            "INSTANCE_OPS_TOKEN" => Some("ops-test".to_owned()),
            "CHRO_CLOUD_GENERATION" => Some("17".to_owned()),
            "CHRO_CLOUD_CONTROL_PLANE_URL" => Some(base.clone()),
            _ => None,
        };
        for missing in [
            "CHRO_CLOUD_INSTANCE_ID",
            "INSTANCE_OPS_TOKEN",
            "CHRO_CLOUD_GENERATION",
            "CHRO_CLOUD_CONTROL_PLANE_URL",
        ] {
            assert!(IdleNotifier::configured(|k| config(k).filter(|_| k != missing)).is_none());
        }
        let mut notifier = IdleNotifier::configured(config).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mock = Router::new().route(
            "/v1/instances/ins_guest/idle",
            post(
                move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                    let tx = tx.clone();
                    async move {
                        assert_eq!(headers["authorization"], "Bearer ops-test");
                        assert_eq!(body, serde_json::json!({"generation":17}));
                        assert!(!headers.contains_key("cf-access-token"));
                        tx.send(()).unwrap();
                        StatusCode::ACCEPTED
                    }
                },
            ),
        );
        let activity = GuestActivity::new();
        let start = activity.0.lock().unwrap().since;
        let observe = |now| activity.0.lock().unwrap().observe(now, 0, 0, 0);
        let deadline = start + Duration::from_secs(1800);
        let early = deadline - Duration::from_millis(1);
        notifier.observe(observe(early), early).await;
        assert!(!notifier.notified && notifier.retry_at.is_none());
        let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        let url = notifier.url.clone();
        notifier.url.set_path("/missing");
        notifier.observe(observe(deadline), deadline).await;
        assert!(!notifier.notified);
        let retry = deadline + Duration::from_secs(60);
        assert_eq!(notifier.retry_at, Some(retry));
        notifier.url = url;
        notifier.observe(true, retry - Duration::from_secs(1)).await;
        assert!(rx.try_recv().is_err());
        notifier.observe(true, retry).await;
        assert!(rx.try_recv().is_ok());
        notifier
            .observe(true, retry + Duration::from_secs(120))
            .await;
        assert!(rx.try_recv().is_err());
        activity.resume();
        notifier
            .observe(observe(Instant::now()), Instant::now())
            .await;
        assert!(!notifier.notified);
        server.abort();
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
    async fn busy_clients_and_transfers_are_counted_and_resume_reopens_admission() {
        use instance_ops::{
            quiesce::{QuiesceOutcome, QuiesceRequest},
            Quiesced,
        };
        let app = crate::test_support::app().await;
        let activity = crate::GuestActivity::new();
        let client = app.state.backend.connected();
        let transfer = activity.admit().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let router = crate::routes::protected_routes()
            .with_state(app.state.clone())
            .layer(axum::Extension(activity.clone()));
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let request = QuiesceRequest::new(base.clone());
        let held = Quiesced::new();
        let response = reqwest::Client::new()
            .post(format!("{base}/rpc/quiesce"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let ack = response.json::<serde_json::Value>().await.unwrap();
        assert_eq!(ack["active_connections"], 2);
        assert_eq!(ack["active_sign_ins"], 0);
        drop(client);
        assert_eq!(
            request.run(&held).await,
            QuiesceOutcome::Busy { running_runs: 0 }
        );
        assert!(activity.admit().is_err());
        assert!(request.resume(&held).await);
        drop(activity.admit().unwrap());
        drop(transfer);
        assert!(request.run(&held).await.safe_to_stop());
        assert!(request.resume(&held).await);
        server.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn active_sign_in_is_busy_even_without_runs_or_clients() {
        use crate::agent_sign_in::{Agent, AgentSignIns};
        use std::os::unix::fs::PermissionsExt;
        let mut app = crate::test_support::app().await;
        let cli = app.dir.path().join("login");
        std::fs::write(&cli, "#!/bin/sh\nread -r code\n").unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        app.state.agent_sign_ins = std::sync::Arc::new(AgentSignIns::new(
            true,
            [(Agent::Claude, cli.to_string_lossy().into_owned())].into(),
        ));
        app.state.agent_sign_ins.start(Agent::Claude).await.unwrap();
        let ack = control(&app, "/rpc/quiesce").await;
        assert_eq!(ack["active_sign_ins"], 1);
        assert_eq!(ack["active_connections"], 0);
        assert_eq!(ack["running_runs"], 0);
        assert_eq!(control(&app, "/rpc/resume").await["accepting_turns"], true);
        app.state
            .agent_sign_ins
            .cancel(Agent::Claude)
            .await
            .unwrap();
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
