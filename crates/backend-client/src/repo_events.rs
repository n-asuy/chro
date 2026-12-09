//! Notification-only repository event WebSocket.
//!
//! The original desktop client deliberately keeps this separate from JSON
//! Patch document streams: a healthy repository can be silent forever, so
//! there is no first-message watchdog. A dropped connection is retried with
//! the original 1s exponential backoff, and a reconnect is surfaced so the
//! consumer can refresh once for notifications missed while offline.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use futures::StreamExt;
use server_contract::{RepoEventFrame, RepoEventFrameType};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{protocol::frame::coding::CloseCode, Message};

use crate::stream::websocket_base;

const RECONNECT_DELAY: Duration = Duration::from_secs(1);
const RECONNECT_DELAY_MAX: Duration = Duration::from_secs(8);
const MAX_INITIAL_CONNECT_ATTEMPTS: usize = 5;

pub use backend_protocol::repo_events::RepoEventStreamEvent;

enum ConnectionEnd {
    Clean,
    Unexpected(String),
    SubscriberGone,
}

pub fn subscribe_repo_events(
    base_url: &str,
    path: &str,
) -> mpsc::UnboundedReceiver<RepoEventStreamEvent> {
    subscribe_repo_events_with_auth(base_url, path, None)
}

pub(crate) fn subscribe_repo_events_with_auth(
    base_url: &str,
    path: &str,
    auth_token: Option<Arc<str>>,
) -> mpsc::UnboundedReceiver<RepoEventStreamEvent> {
    let url = format!("{}{}", websocket_base(base_url), path);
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
                    if tx.send(RepoEventStreamEvent::Disconnected(error)).is_err() {
                        break;
                    }
                }
                Err(error) => {
                    if tx
                        .send(RepoEventStreamEvent::Disconnected(format!("{error:#}")))
                        .is_err()
                    {
                        break;
                    }
                }
            }

            if !connected && !ever_connected {
                retry_count += 1;
                if retry_count > MAX_INITIAL_CONNECT_ATTEMPTS {
                    let _ = tx.send(RepoEventStreamEvent::Disconnected(
                        "Unable to connect".into(),
                    ));
                    break;
                }
            } else {
                // The JS registry resets retryCount in `onopen`, so every
                // post-connect drop begins again at one second.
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
    tx: &mpsc::UnboundedSender<RepoEventStreamEvent>,
    ever_connected: bool,
) -> Result<(ConnectionEnd, bool)> {
    // Event-bus streams use `expectInitialMessage: false` upstream, which also
    // means the shared registry does not arm either first-frame watchdog.
    let request = crate::auth::websocket_request(url, auth_token)?;
    let (socket, _response) = tokio_tungstenite::connect_async(request)
        .await
        .with_context(|| format!("connect {url}"))?;
    let (_write, mut read) = socket.split();
    if tx
        .send(RepoEventStreamEvent::Connected {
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
                    ConnectionEnd::Unexpected(format!(
                        "read repository event websocket frame: {error}"
                    )),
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

        let frame: RepoEventFrame = match serde_json::from_str(&text) {
            Ok(frame) => frame,
            Err(error) => {
                tracing::warn!(target: "backend", %error, %text, "invalid repository event frame");
                continue;
            }
        };
        if frame.frame_type != RepoEventFrameType::RepoEvent {
            continue;
        }
        if tx.send(RepoEventStreamEvent::Event(frame.payload)).is_err() {
            return Ok((ConnectionEnd::SubscriberGone, true));
        }
    }
}

pub use backend_protocol::repo_events::{
    is_remote_tracking_ref, ref_names_branch, repo_event_matches, RepoEventFilter,
    WORKING_TREE_GIT_KINDS,
};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reconnect_delay_matches_the_original_sequence_and_cap() {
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
