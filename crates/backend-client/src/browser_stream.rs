//! Bidirectional CDP browser stream used by the in-pane live browser.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use futures::{SinkExt, StreamExt};
use server_contract::{BrowserInboundFrame, BrowserOutboundFrame, BrowserQuery};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::stream::websocket_base;

const RECONNECT_DELAY: Duration = Duration::from_millis(500);
const RECONNECT_DELAY_MAX: Duration = Duration::from_secs(8);

pub use backend_protocol::browser_stream::BrowserStreamEvent;

pub struct BrowserSubscription {
    pub commands: mpsc::UnboundedSender<BrowserInboundFrame>,
    pub events: mpsc::UnboundedReceiver<BrowserStreamEvent>,
}

pub fn subscribe_browser(base_url: &str, query: BrowserQuery) -> BrowserSubscription {
    subscribe_browser_with_auth(base_url, query, None)
}

pub(crate) fn subscribe_browser_with_auth(
    base_url: &str,
    query: BrowserQuery,
    auth_token: Option<Arc<str>>,
) -> BrowserSubscription {
    let url = browser_stream_url(base_url, &query).expect("backend base URL must be valid");
    let (command_tx, command_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    tokio::spawn(run_subscription(url, auth_token, command_rx, event_tx));
    BrowserSubscription {
        commands: command_tx,
        events: event_rx,
    }
}

fn browser_stream_url(base_url: &str, query: &BrowserQuery) -> Result<String> {
    let mut url = reqwest::Url::parse(&format!(
        "{}{}",
        websocket_base(base_url).trim_end_matches('/'),
        server_contract::paths::BROWSER_STREAM
    ))
    .context("parse browser stream URL")?;
    {
        let mut pairs = url.query_pairs_mut();
        if let Some(initial_url) = &query.url {
            pairs.append_pair("url", initial_url);
        }
        if let Some(headless) = query.headless {
            pairs.append_pair("headless", if headless { "true" } else { "false" });
        }
        if let Some(width) = query.width {
            pairs.append_pair("width", &width.to_string());
        }
        if let Some(height) = query.height {
            pairs.append_pair("height", &height.to_string());
        }
    }
    Ok(url.into())
}

async fn run_subscription(
    url: String,
    auth_token: Option<Arc<str>>,
    mut commands: mpsc::UnboundedReceiver<BrowserInboundFrame>,
    events: mpsc::UnboundedSender<BrowserStreamEvent>,
) {
    let mut reconnected = false;
    let mut delay = RECONNECT_DELAY;
    loop {
        if events.send(BrowserStreamEvent::Connecting).is_err() {
            return;
        }
        match run_connection(
            &url,
            auth_token.as_deref(),
            &mut commands,
            &events,
            reconnected,
        )
        .await
        {
            Ok(ConnectionEnd::SubscriberGone | ConnectionEnd::CommandsClosed) => return,
            Ok(ConnectionEnd::Disconnected(error)) | Err(error) => {
                let error = match error {
                    ConnectionError::Message(error) => error,
                    ConnectionError::Failure(error) => format!("{error:#}"),
                };
                if events
                    .send(BrowserStreamEvent::Disconnected(error))
                    .is_err()
                {
                    return;
                }
            }
        }
        reconnected = true;
        tokio::select! {
            _ = events.closed() => return,
            _ = tokio::time::sleep(delay) => {}
        }
        delay = (delay * 2).min(RECONNECT_DELAY_MAX);
    }
}

enum ConnectionEnd {
    SubscriberGone,
    CommandsClosed,
    Disconnected(ConnectionError),
}

enum ConnectionError {
    Message(String),
    Failure(anyhow::Error),
}

impl From<anyhow::Error> for ConnectionError {
    fn from(error: anyhow::Error) -> Self {
        Self::Failure(error)
    }
}

async fn run_connection(
    url: &str,
    auth_token: Option<&str>,
    commands: &mut mpsc::UnboundedReceiver<BrowserInboundFrame>,
    events: &mpsc::UnboundedSender<BrowserStreamEvent>,
    reconnected: bool,
) -> Result<ConnectionEnd, ConnectionError> {
    let request = crate::auth::websocket_request(url, auth_token)?;
    let (socket, _response) = tokio_tungstenite::connect_async(request)
        .await
        .with_context(|| format!("connect browser stream {url}"))?;
    let (mut write, mut read) = socket.split();
    if events
        .send(BrowserStreamEvent::Connected { reconnected })
        .is_err()
    {
        return Ok(ConnectionEnd::SubscriberGone);
    }

    loop {
        tokio::select! {
            _ = events.closed() => return Ok(ConnectionEnd::SubscriberGone),
            command = commands.recv() => {
                let Some(command) = command else {
                    return Ok(ConnectionEnd::CommandsClosed);
                };
                let text = serde_json::to_string(&command)
                    .context("encode browser command")?;
                write.send(Message::Text(text)).await
                    .context("send browser command")?;
            }
            message = read.next() => {
                let Some(message) = message else {
                    return Ok(ConnectionEnd::Disconnected(ConnectionError::Message("browser stream closed".into())));
                };
                let message = message.context("read browser stream frame")?;
                let text = match message {
                    Message::Text(text) => text.to_string(),
                    Message::Binary(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                    Message::Close(_) => {
                        return Ok(ConnectionEnd::Disconnected(ConnectionError::Message("browser stream closed".into())));
                    }
                    _ => continue,
                };
                let frame = match serde_json::from_str::<BrowserOutboundFrame>(&text) {
                    Ok(frame) => frame,
                    Err(error) => {
                        tracing::warn!(target: "browser", %error, "invalid browser stream frame");
                        continue;
                    }
                };
                let event = match frame {
                    BrowserOutboundFrame::Ready { .. } => continue,
                    BrowserOutboundFrame::Frame { data, metadata } => {
                        BrowserStreamEvent::Frame { data, metadata }
                    }
                    BrowserOutboundFrame::State { state } => BrowserStreamEvent::State(state),
                    BrowserOutboundFrame::Tabs { tabs } => BrowserStreamEvent::Tabs(tabs),
                    BrowserOutboundFrame::Error { message } => BrowserStreamEvent::Error(message),
                };
                if events.send(event).is_err() {
                    return Ok(ConnectionEnd::SubscriberGone);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_stream_url_preserves_initial_url_and_launch_mode() {
        let url = browser_stream_url(
            "http://127.0.0.1:9000/",
            &BrowserQuery {
                url: Some("https://example.com/a b?q=1&x=2".into()),
                headless: Some(true),
                width: Some(1280),
                height: Some(800),
            },
        )
        .unwrap();
        let parsed = reqwest::Url::parse(&url).unwrap();
        assert_eq!(parsed.scheme(), "ws");
        assert_eq!(parsed.path(), "/streams/browser");
        let pairs = parsed
            .query_pairs()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(
            pairs.get("url").map(|value| value.as_ref()),
            Some("https://example.com/a b?q=1&x=2")
        );
        assert_eq!(
            pairs.get("headless").map(|value| value.as_ref()),
            Some("true")
        );
        assert_eq!(pairs.get("width").map(|value| value.as_ref()), Some("1280"));
        assert_eq!(pairs.get("height").map(|value| value.as_ref()), Some("800"));
    }
}
