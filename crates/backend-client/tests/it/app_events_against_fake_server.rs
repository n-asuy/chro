use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use backend_client::{AppEventStreamEvent, UiEventKind};
use server_contract::{LogEntry, UiEventPayload};

async fn app_events(ws: WebSocketUpgrade) -> impl IntoResponse {
    ws.on_upgrade(move |mut socket: WebSocket| async move {
        socket
            .send(Message::Text(
                serde_json::to_string(&LogEntry::UiEvent(UiEventPayload {
                    kind: UiEventKind::OpenSettings,
                    data: Some(serde_json::json!({"section": "agents"})),
                }))
                .unwrap(),
            ))
            .await
            .unwrap();
        socket.send(Message::Text("not-json".into())).await.unwrap();
        while socket.recv().await.is_some() {}
    })
}

async fn recv(
    rx: &mut backend_api::rt::sync::mpsc::UnboundedReceiver<AppEventStreamEvent>,
) -> AppEventStreamEvent {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("app event within deadline")
        .expect("app event stream alive")
}

#[tokio::test]
async fn typed_app_event_stream_keeps_ui_kind_and_lossless_data() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let router = Router::new().route("/rpc/events", get(app_events));
            let (addr, _server) = super::support::serve(router).await;

            let client = backend_client::native_client(addr);
            let mut events = client.subscribe_app_events();
            assert_eq!(
                recv(&mut events).await,
                AppEventStreamEvent::Connected { reconnected: false }
            );
            assert_eq!(
                recv(&mut events).await,
                AppEventStreamEvent::Entry(LogEntry::UiEvent(UiEventPayload {
                    kind: UiEventKind::OpenSettings,
                    data: Some(serde_json::json!({"section": "agents"})),
                }))
            );
        })
        .await;
}
