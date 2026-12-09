//! Global server event WebSocket.
//!
//! This is an event bus, not a JSON Patch document. It may stay silent when
//! history is empty, so it intentionally has no first-message watchdog. A
//! dropped connection is retried with the same bounded-initial/indefinite-after-
//! success policy as repository notifications.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use futures::StreamExt;
use server_contract::LogEntry;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{protocol::frame::coding::CloseCode, Message};

use crate::stream::websocket_base;

const RECONNECT_DELAY: Duration = Duration::from_secs(1);
const RECONNECT_DELAY_MAX: Duration = Duration::from_secs(8);
const MAX_INITIAL_CONNECT_ATTEMPTS: usize = 5;

pub use backend_protocol::app_events::AppEventStreamEvent;

enum ConnectionEnd {
    Clean,
    Unexpected(String),
    SubscriberGone,
}

pub fn subscribe_app_events(base_url: &str) -> mpsc::UnboundedReceiver<AppEventStreamEvent> {
    subscribe_app_events_with_auth(base_url, None)
}

pub(crate) fn subscribe_app_events_with_auth(
    base_url: &str,
    auth_token: Option<Arc<str>>,
) -> mpsc::UnboundedReceiver<AppEventStreamEvent> {
    let url = format!(
        "{}{}",
        websocket_base(base_url),
        server_contract::paths::APP_EVENTS
    );
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut ever_connected = false;
        let mut retry_count = 0usize;

        loop {
            let result = run_connection(&url, auth_token.as_deref(), &tx, ever_connected).await;
            let connected = result.as_ref().is_ok_and(|(_, connected)| *connected);
            if connected {
                ever_connected = true;
                retry_count = 0;
            }

            match result {
                Ok((ConnectionEnd::Clean | ConnectionEnd::SubscriberGone, _)) => break,
                Ok((ConnectionEnd::Unexpected(error), _)) => {
                    if tx.send(AppEventStreamEvent::Disconnected(error)).is_err() {
                        break;
                    }
                }
                Err(error) => {
                    if tx
                        .send(AppEventStreamEvent::Disconnected(format!("{error:#}")))
                        .is_err()
                    {
                        break;
                    }
                }
            }

            if !connected && !ever_connected {
                retry_count += 1;
                if retry_count > MAX_INITIAL_CONNECT_ATTEMPTS {
                    let _ = tx.send(AppEventStreamEvent::Disconnected(
                        "Unable to connect".into(),
                    ));
                    break;
                }
            } else {
                retry_count = 1;
            }

            let exponent = retry_count.saturating_sub(1).min(3) as u32;
            let delay = (RECONNECT_DELAY * 2_u32.pow(exponent)).min(RECONNECT_DELAY_MAX);
            tokio::select! {
                _ = tx.closed() => break,
                _ = tokio::time::sleep(delay) => {}
            }
        }
    });
    rx
}

async fn run_connection(
    url: &str,
    auth_token: Option<&str>,
    tx: &mpsc::UnboundedSender<AppEventStreamEvent>,
    ever_connected: bool,
) -> Result<(ConnectionEnd, bool)> {
    let request = crate::auth::websocket_request(url, auth_token)?;
    let (socket, _response) = tokio_tungstenite::connect_async(request)
        .await
        .with_context(|| format!("connect {url}"))?;
    let (_write, mut read) = socket.split();
    if tx
        .send(AppEventStreamEvent::Connected {
            reconnected: ever_connected,
        })
        .is_err()
    {
        return Ok((ConnectionEnd::SubscriberGone, true));
    }

    loop {
        let message = tokio::select! {
            _ = tx.closed() => return Ok((ConnectionEnd::SubscriberGone, true)),
            message = read.next() => message,
        };
        let Some(message) = message else {
            return Ok((ConnectionEnd::Unexpected("stream closed".into()), true));
        };
        let message = match message {
            Ok(message) => message,
            Err(error) => {
                return Ok((
                    ConnectionEnd::Unexpected(format!("read app event websocket frame: {error}")),
                    true,
                ));
            }
        };
        let text = match message {
            Message::Text(text) => text.to_string(),
            Message::Binary(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Message::Close(frame) => {
                let clean = frame
                    .as_ref()
                    .is_some_and(|frame| frame.code == CloseCode::Normal);
                return Ok((
                    if clean {
                        ConnectionEnd::Clean
                    } else {
                        ConnectionEnd::Unexpected("stream closed".into())
                    },
                    true,
                ));
            }
            _ => continue,
        };

        let entry = match serde_json::from_str::<LogEntry>(&text) {
            Ok(entry) => entry,
            Err(error) => {
                tracing::warn!(target: "backend", %error, %text, "invalid app event frame");
                continue;
            }
        };
        if tx.send(AppEventStreamEvent::Entry(entry)).is_err() {
            return Ok((ConnectionEnd::SubscriberGone, true));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_delay_matches_the_notification_stream_contract() {
        let delays = (1usize..=6)
            .map(|retry_count| {
                let exponent = retry_count.saturating_sub(1).min(3) as u32;
                (RECONNECT_DELAY * 2_u32.pow(exponent)).min(RECONNECT_DELAY_MAX)
            })
            .collect::<Vec<_>>();
        assert_eq!(
            delays,
            vec![
                Duration::from_secs(1),
                Duration::from_secs(2),
                Duration::from_secs(4),
                Duration::from_secs(8),
                Duration::from_secs(8),
                Duration::from_secs(8),
            ]
        );
    }
}
