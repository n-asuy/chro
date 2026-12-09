use std::{sync::Arc, time::Duration};

use futures::StreamExt;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

fn next_delay(delay: Duration) -> Duration {
    (delay * 2).min(Duration::from_secs(30))
}

pub(crate) fn subscribe(
    base_url: &str,
    path: &str,
    token: Option<Arc<str>>,
) -> mpsc::UnboundedReceiver<()> {
    let url = format!("{}{}", crate::stream::websocket_base(base_url), path);
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut delay = Duration::from_secs(1);
        loop {
            let request = match crate::auth::websocket_request(&url, token.as_deref()) {
                Ok(request) => request,
                Err(_) => break,
            };
            let connection = tokio::select! {
                _ = tx.closed() => break,
                connection = tokio::time::timeout(crate::stream::CONNECT_TIMEOUT, tokio_tungstenite::connect_async(request)) => connection,
            };
            if let Ok(Ok((mut socket, _))) = connection {
                loop {
                    let message = tokio::select! {
                        _ = tx.closed() => return,
                        message = socket.next() => message,
                    };
                    match message {
                        Some(Ok(Message::Text(text))) if text == "updated" => {
                            delay = Duration::from_secs(1);
                            if tx.send(()).is_err() {
                                return;
                            }
                        }
                        None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                        _ => {}
                    }
                }
            }
            tokio::select! {
                _ = tx.closed() => break,
                _ = tokio::time::sleep(delay) => {}
            }
            delay = next_delay(delay);
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn backoff_doubles_to_thirty_seconds() {
        let mut delay = Duration::from_secs(1);
        let mut seconds = Vec::new();
        for _ in 0..7 {
            seconds.push(delay.as_secs());
            delay = next_delay(delay);
        }
        assert_eq!(seconds, [1, 2, 4, 8, 16, 30, 30]);
    }
}
