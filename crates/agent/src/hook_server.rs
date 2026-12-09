//! Local hook server. Coding agents post lifecycle events here; the app reacts
//! (notifications, run-state updates). Bound to loopback, started in the
//! background after the window is visible.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

/// Default port observed in the reconstruction.
pub const DEFAULT_HOOK_PORT: u16 = 31416;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookEvent {
    pub session: String,
    pub kind: String,
    #[serde(default)]
    pub message: Option<String>,
}

pub struct HookServer {
    pub port: u16,
    events: tokio::sync::mpsc::Sender<HookEvent>,
}

impl HookServer {
    /// Create a bounded event bridge. HTTP acknowledgement is returned only
    /// after the event has entered this queue; a full or detached consumer is
    /// reported as unavailable instead of silently dropping lifecycle data.
    pub fn channel(port: u16) -> (Self, tokio::sync::mpsc::Receiver<HookEvent>) {
        let (events, receiver) = tokio::sync::mpsc::channel(256);
        (Self { port, events }, receiver)
    }

    /// Build the router (separately testable from the bind).
    pub fn router(events: tokio::sync::mpsc::Sender<HookEvent>) -> Router {
        Router::new()
            .route("/healthz", get(|| async { "ok" }))
            .route("/hooks/event", post(on_event))
            .with_state(events)
    }

    /// Bind loopback and serve until the process exits.
    pub async fn serve(&self) -> std::io::Result<()> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", self.port)).await?;
        tracing::info!(target: "agent", port = self.port, "Hook server listening");
        axum::serve(listener, HookServer::router(self.events.clone())).await
    }
}

async fn on_event(
    State(events): State<tokio::sync::mpsc::Sender<HookEvent>>,
    Json(event): Json<HookEvent>,
) -> (StatusCode, Json<serde_json::Value>) {
    tracing::debug!(target: "agent", session = %event.session, kind = %event.kind, "hook event");
    match events.try_send(event) {
        Ok(()) => (StatusCode::OK, Json(serde_json::json!({ "ok": true }))),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "ok": false })),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn channel_delivers_events_instead_of_acknowledging_and_dropping_them() {
        let (server, mut events) = HookServer::channel(0);
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, HookServer::router(server.events))
                .await
                .unwrap();
        });
        let response = reqwest::Client::new()
            .post(format!("http://{address}/hooks/event"))
            .json(&serde_json::json!({"session":"run-1","kind":"completed"}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(events.recv().await.unwrap().session, "run-1");
    }
}
