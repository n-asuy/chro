//! Global event streaming endpoints.

use axum::{
    extract::{
        ws::{WebSocket, WebSocketUpgrade},
        State,
    },
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use futures::{SinkExt, StreamExt};
pub(crate) use server_contract::UiEventRequest;

use crate::{ApiError, AppState};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/events", get(stream_app_events))
        .route("/events/ui", post(trigger_ui_event))
}

async fn stream_app_events(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
) -> impl IntoResponse {
    // UI events keep their own log, so an event raised before the window
    // connected (a tray "open settings") still arrives.
    let events = state.runtime().events().ui_events();
    ws.on_upgrade(move |socket| handle_app_events_ws(socket, events))
}

async fn handle_app_events_ws(
    socket: WebSocket,
    mut events: futures::stream::BoxStream<'static, log_types::LogEntry>,
) {
    let (mut sender, mut ws_receiver) = socket.split();

    tokio::spawn(async move { while let Some(Ok(_)) = ws_receiver.next().await {} });

    while let Some(entry) = events.next().await {
        if sender.send(entry.to_ws_message_unchecked()).await.is_err() {
            break;
        }
    }
}

async fn trigger_ui_event(
    State(state): State<AppState>,
    Json(payload): Json<UiEventRequest>,
) -> Result<StatusCode, ApiError> {
    state
        .runtime()
        .events()
        .emit_ui_event(payload.kind, payload.data);
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use log_types::UiEventKind;
    use log_types::{LogEntry, UiEventPayload};

    /// An event raised before the window connected still reaches it.
    #[tokio::test]
    async fn a_ui_event_raised_before_connecting_arrives() {
        let dir = tempfile::tempdir().unwrap();
        let db = db::DBService::new_with_path(dir.path().join("events.db"))
            .await
            .unwrap();
        let events = events::EventService::new(db);
        events.emit_ui_event(UiEventKind::OpenSettings, None);

        let first = events.ui_events().next().await;

        assert_eq!(
            first,
            Some(LogEntry::UiEvent(UiEventPayload::new(
                UiEventKind::OpenSettings,
                None
            )))
        );
    }
}
