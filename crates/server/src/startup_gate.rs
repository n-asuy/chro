//! Startup work that must finish before the server runs anything able to
//! start a process, kept off the path to the first projects response.
//!
//! A GUI-launched server begins with the OS default `PATH`. Merging the
//! login shell's `PATH` spawns that shell, which takes from a few
//! milliseconds to seconds depending on the user's profile, and the
//! recommended executor profile is chosen from the agents found on the merged
//! `PATH`. The server starts serving while that runs. Until it finishes, only
//! the read-only startup reads below are answered; every other request
//! (anything that might launch an agent, a terminal or a tool, or read the
//! executor profile) waits. Waiting requests are delayed, never refused.

use axum::extract::{Request, State};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::Response;
use server_contract::paths;
use tokio::sync::watch;

/// Opens the gate when dropped, so a panicking startup task cannot leave
/// requests waiting forever.
pub(crate) struct StartupGateOpener(watch::Sender<bool>);

impl StartupGateOpener {
    pub(crate) fn open(self) {}
}

impl Drop for StartupGateOpener {
    fn drop(&mut self) {
        self.0.send_replace(true);
    }
}

#[derive(Clone)]
pub(crate) struct StartupGate(watch::Receiver<bool>);

impl StartupGate {
    pub(crate) fn closed() -> (StartupGateOpener, StartupGate) {
        let (sender, receiver) = watch::channel(false);
        (StartupGateOpener(sender), StartupGate(receiver))
    }

    pub(crate) async fn wait(&self) {
        let mut receiver = self.0.clone();
        // A dropped opener has already published `true`.
        let _ = receiver.wait_for(|open| *open).await;
    }

    pub(crate) fn is_open(&self) -> bool {
        *self.0.borrow()
    }
}

/// Requests the desktop needs for its first paint. Each one only reads the
/// database or the in-memory event state; none starts a process or reads the
/// executor profile.
pub(crate) fn is_startup_read(method: &Method, path: &str) -> bool {
    method == Method::GET
        && matches!(
            path,
            paths::HEALTH
                | paths::PROJECTS
                | paths::UI_STATE
                | paths::TASK_STREAM
                | paths::APP_EVENTS
        )
}

pub(crate) async fn hold_until_open(
    State(gate): State<StartupGate>,
    request: Request,
    next: Next,
) -> Response {
    if !gate.is_open() && !is_startup_read(request.method(), request.uri().path()) {
        gate.wait().await;
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use axum::body::Body;
    use axum::routing::{get, post};
    use axum::Router;
    use tower::ServiceExt as _;

    use super::*;

    fn gated_router(gate: StartupGate) -> Router {
        Router::new()
            .route(paths::PROJECTS, get(|| async { "projects" }))
            .route(
                paths::UI_STATE,
                get(|| async { "ui" }).put(|| async { "put" }),
            )
            .route(paths::EXECUTOR_PROFILE, get(|| async { "profile" }))
            .route(paths::TASKS, post(|| async { "created" }))
            .layer(axum::middleware::from_fn_with_state(gate, hold_until_open))
    }

    async fn status_within(router: &Router, method: Method, path: &str, limit: Duration) -> bool {
        let request = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())
            .unwrap();
        tokio::time::timeout(limit, router.clone().oneshot(request))
            .await
            .is_ok_and(|response| response.unwrap().status().is_success())
    }

    #[tokio::test]
    async fn startup_reads_are_served_while_the_gate_is_closed() {
        let (_opener, gate) = StartupGate::closed();
        let router = gated_router(gate);
        let limit = Duration::from_secs(5);
        assert!(status_within(&router, Method::GET, paths::PROJECTS, limit).await);
        assert!(status_within(&router, Method::GET, paths::UI_STATE, limit).await);
    }

    #[tokio::test]
    async fn every_other_request_waits_for_the_gate_and_then_completes() {
        let (opener, gate) = StartupGate::closed();
        let router = gated_router(gate);
        let short = Duration::from_millis(100);
        for (method, path) in [
            (Method::GET, paths::EXECUTOR_PROFILE),
            (Method::POST, paths::TASKS),
            // Same path as a startup read, but a write.
            (Method::PUT, paths::UI_STATE),
        ] {
            assert!(
                !status_within(&router, method.clone(), path, short).await,
                "{method} {path} ran before the startup gate opened"
            );
        }
        let waiting = tokio::spawn({
            let router = router.clone();
            async move {
                status_within(&router, Method::POST, paths::TASKS, Duration::from_secs(5)).await
            }
        });
        tokio::time::sleep(short).await;
        assert!(!waiting.is_finished());
        opener.open();
        assert!(
            waiting.await.unwrap(),
            "a held request completes once the gate opens"
        );
        assert!(status_within(&router, Method::GET, paths::EXECUTOR_PROFILE, short).await);
    }

    #[tokio::test]
    async fn a_dropped_opener_still_releases_waiting_requests() {
        let (opener, gate) = StartupGate::closed();
        let router = gated_router(gate);
        drop(opener);
        assert!(status_within(&router, Method::POST, paths::TASKS, Duration::from_secs(5)).await);
    }

    #[test]
    fn only_get_startup_reads_bypass_the_gate() {
        for path in [
            paths::HEALTH,
            paths::PROJECTS,
            paths::UI_STATE,
            paths::TASK_STREAM,
            paths::APP_EVENTS,
        ] {
            assert!(is_startup_read(&Method::GET, path), "{path}");
            assert!(!is_startup_read(&Method::POST, path), "{path}");
        }
        for path in [
            paths::EXECUTOR_PROFILE,
            paths::EXECUTOR_MODELS,
            paths::TASKS,
            paths::TASK_RUNS,
            paths::ENSURE_PROJECT,
            paths::TASK_DRAFT_STREAM,
            "/rpc/projects/",
        ] {
            assert!(!is_startup_read(&Method::GET, path), "{path}");
        }
    }
}
