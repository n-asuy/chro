use futures::StreamExt;
use std::{sync::Arc, time::Duration};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

/// `None` requests an authoritative resync after connection or reconnect.
pub(crate) fn subscribe(
    url: &str,
    token: Option<Arc<str>>,
) -> mpsc::UnboundedReceiver<Option<String>> {
    let url = crate::stream::websocket_base(url);
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut delay = Duration::from_secs(1);
        loop {
            let request = match crate::auth::websocket_request(&url, token.as_deref()) {
                Ok(request) => request,
                Err(_) => return,
            };
            let connection = tokio::select! {
                _ = tx.closed() => return,
                connection = tokio::time::timeout(crate::stream::CONNECT_TIMEOUT, tokio_tungstenite::connect_async(request)) => connection,
            };
            if let Ok(Ok((mut socket, _))) = connection {
                delay = Duration::from_secs(1);
                if tx.send(None).is_err() {
                    return;
                }
                loop {
                    let message = tokio::select! { _ = tx.closed() => return, message = socket.next() => message };
                    match message {
                        Some(Ok(Message::Text(text))) => {
                            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                                if let Some(path) = value
                                    .get("relative_path")
                                    .and_then(serde_json::Value::as_str)
                                {
                                    if tx.send(Some(path.to_string())).is_err() {
                                        return;
                                    }
                                }
                            }
                        }
                        None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                        _ => {}
                    }
                }
            }
            tokio::select! { _ = tx.closed() => return, _ = tokio::time::sleep(delay) => {} }
            delay = (delay * 2).min(Duration::from_secs(30));
        }
    });
    rx
}
