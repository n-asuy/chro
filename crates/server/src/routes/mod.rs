//! HTTP route modules.
//!
//! Route organization:
//! - `rpc/`: Domain-split RPC endpoints (projects, tasks, task_runs, sessions, etc.)
//! - `stream_sources`: message sources shared by the WebSocket routes and paired devices
//! - `streams`: WebSocket streams for real-time data (JSON Patch)
//! - `health`: Health check endpoint

use axum::{routing::get, Json, Router};

use crate::{operator, AppState};

pub(crate) mod frontend;
pub(crate) mod git_http;
pub(crate) mod rpc;
pub(crate) mod stream_sources;
pub(crate) mod streams;

/// Every endpoint behind the owner credential: `/health`, the app's `/rpc`
/// and `/streams`, and the cloud session transfer under `/git`. The HTTP
/// listener serves this table (with the operator API beside it, which admits
/// each call itself), and [`api_router`] adds the operator API to it for
/// in-process callers, so the two can never list different routes.
pub(crate) fn protected_routes() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .merge(rpc::sessions_router())
        .nest("/rpc", rpc::router())
        .nest("/git", git_http::router())
        .nest("/streams", streams::router())
}

/// Every API endpoint the server answers, bound to `state`: the protected
/// routes and the operator API (`/v1`). Paired devices are dispatched into
/// this router in-process.
pub(crate) fn api_router(state: AppState) -> Router {
    protected_routes()
        .merge(operator::router(state.clone()))
        .with_state(state)
}

async fn health(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> Result<Json<server_contract::HealthResponse>, crate::ApiError> {
    let identity = state.identity();
    Ok(Json(server_contract::HealthResponse {
        version: Some(env!("CARGO_PKG_VERSION").into()),
        runtime_id: Some(identity.runtime_id.clone()),
        pid: Some(identity.pid),
        started_at: Some(
            identity
                .started_at
                .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true),
        ),
        running_turns: Some(state.running_turns().await?),
        connected_clients: Some(state.connected_clients()),
        draining: state.backend.draining(),
        ..server_contract::HealthResponse::current()
    }))
}

#[cfg(test)]
mod tests {
    use axum::{body::Body, http::Request, http::StatusCode};
    use tower::ServiceExt;

    use crate::test_support;

    /// A cloud session's computer moves its work through `/git`. The HTTP
    /// listener once kept its own copy of this table without it, so every
    /// transfer to a cloud instance hit the web-client fallback.
    #[tokio::test]
    async fn the_listener_serves_every_protected_route_including_git() {
        let app = test_support::app().await;
        let session = uuid::Uuid::new_v4();
        for path in [
            "/health".to_string(),
            "/rpc/projects".to_string(),
            // An unknown service is refused by the git handler itself; an
            // unrouted path would be a bare 404.
            format!("/git/{session}/info/refs?service=nothing"),
        ] {
            let response = super::protected_routes()
                .with_state(app.state.clone())
                .oneshot(Request::get(&path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_ne!(
                response.status(),
                StatusCode::NOT_FOUND,
                "{path} is not routed"
            );
        }
    }
}
