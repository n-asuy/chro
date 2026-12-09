//! A message socket: WebSocket text and binary messages and a close with a
//! code. The link talks to it through the `Socket` trait so tests can swap in
//! an in-memory pair.
use crate::Endpoint;
use futures::{future::BoxFuture, SinkExt, StreamExt};
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex};
use tokio_tungstenite::tungstenite::{
    protocol::{frame::coding::CloseCode, CloseFrame},
    Message as WsMessage,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    Text(String),
    Binary(Vec<u8>),
}

/// The socket ended: the close code and reason, and whether the other side
/// (or the network) ended it rather than this side.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("socket closed ({code}): {reason}")]
pub struct SocketClosed {
    pub code: u16,
    pub reason: String,
    pub remote: bool,
}

impl SocketClosed {
    pub fn abnormal(reason: impl Into<String>) -> Self {
        Self {
            code: 1006,
            reason: reason.into(),
            remote: true,
        }
    }
}

pub(crate) mod close_code {
    pub const NORMAL: u16 = 1000;
    pub const INVALID_HANDSHAKE: u16 = 4001;
    pub const HANDSHAKE_TIMEOUT: u16 = 4002;
    pub const TOO_MANY_DECRYPTION_FAILURES: u16 = 4003;
}

pub trait Socket: Send + Sync + 'static {
    /// Resolves once the message is handed to the transport.
    fn send(&self, message: Message) -> BoxFuture<'_, Result<(), SocketClosed>>;
    /// The next message; one reader at a time.
    fn receive(&self) -> BoxFuture<'_, Result<Message, SocketClosed>>;
    /// Starts a close; later sends and receives fail.
    fn close(&self, code: u16, reason: &str);
}

pub trait Connector: Send + Sync + 'static {
    /// Opens the TCP connection and completes the WebSocket upgrade.
    fn connect(&self, endpoint: &Endpoint) -> BoxFuture<'static, Result<Arc<dyn Socket>, String>>;
}

/// Plain `ws://` over TCP. The link's content is end-to-end encrypted, so
/// the transport needs no TLS; `wss://` endpoints are refused here.
pub struct WebSocketConnector;

impl Connector for WebSocketConnector {
    fn connect(&self, endpoint: &Endpoint) -> BoxFuture<'static, Result<Arc<dyn Socket>, String>> {
        let endpoint = endpoint.clone();
        Box::pin(async move {
            if endpoint.secure {
                return Err("wss:// endpoints are not supported by this version".into());
            }
            let tcp = tokio::net::TcpStream::connect((endpoint.socket_host(), endpoint.port))
                .await
                .map_err(|e| e.to_string())?;
            tcp.set_nodelay(true).map_err(|e| e.to_string())?;
            let url = format!("{endpoint}/");
            let (ws, _) = tokio_tungstenite::client_async(url, tcp)
                .await
                .map_err(|e| e.to_string())?;
            Ok(Arc::new(WebSocket::spawn(ws)) as Arc<dyn Socket>)
        })
    }
}

enum Outbound {
    Send(
        Message,
        tokio::sync::oneshot::Sender<Result<(), SocketClosed>>,
    ),
    Close(u16, String),
}

/// A WebSocket driven by two tasks: a writer that owns the sink and a reader
/// that owns the stream, so `close` can be synchronous.
struct WebSocket {
    outbound: mpsc::UnboundedSender<Outbound>,
    inbound: Mutex<mpsc::UnboundedReceiver<Result<Message, SocketClosed>>>,
}

impl WebSocket {
    fn spawn<S>(ws: tokio_tungstenite::WebSocketStream<S>) -> Self
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let (mut sink, mut stream) = ws.split();
        let (outbound, mut commands) = mpsc::unbounded_channel::<Outbound>();
        let (deliver, inbound) = mpsc::unbounded_channel();
        let reader_deliver = deliver.clone();
        let reader = tokio::spawn(async move {
            while let Some(item) = stream.next().await {
                let message = match item {
                    Ok(WsMessage::Text(text)) => Message::Text(text),
                    Ok(WsMessage::Binary(bytes)) => Message::Binary(bytes),
                    Ok(WsMessage::Close(frame)) => {
                        let (code, reason) = frame
                            .map(|f| (u16::from(f.code), f.reason.to_string()))
                            .unwrap_or((1005, String::new()));
                        let _ = reader_deliver.send(Err(SocketClosed {
                            code,
                            reason,
                            remote: true,
                        }));
                        return;
                    }
                    Ok(_) => continue,
                    Err(e) => {
                        let _ = reader_deliver.send(Err(SocketClosed::abnormal(e.to_string())));
                        return;
                    }
                };
                if reader_deliver.send(Ok(message)).is_err() {
                    return;
                }
            }
            let _ = reader_deliver.send(Err(SocketClosed::abnormal("connection ended")));
        });
        tokio::spawn(async move {
            while let Some(command) = commands.recv().await {
                match command {
                    Outbound::Send(message, ack) => {
                        let frame = match message {
                            Message::Text(text) => WsMessage::Text(text),
                            Message::Binary(bytes) => WsMessage::Binary(bytes),
                        };
                        let result = sink
                            .send(frame)
                            .await
                            .map_err(|e| SocketClosed::abnormal(e.to_string()));
                        let failed = result.is_err();
                        let _ = ack.send(result);
                        if failed {
                            break;
                        }
                    }
                    Outbound::Close(code, reason) => {
                        let _ = sink
                            .send(WsMessage::Close(Some(CloseFrame {
                                code: CloseCode::from(code),
                                reason: reason.clone().into(),
                            })))
                            .await;
                        let _ = sink.close().await;
                        let _ = deliver.send(Err(SocketClosed {
                            code,
                            reason,
                            remote: false,
                        }));
                        break;
                    }
                }
            }
            reader.abort();
        });
        Self {
            outbound,
            inbound: Mutex::new(inbound),
        }
    }
}

impl Socket for WebSocket {
    fn send(&self, message: Message) -> BoxFuture<'_, Result<(), SocketClosed>> {
        Box::pin(async move {
            let (ack, done) = tokio::sync::oneshot::channel();
            self.outbound
                .send(Outbound::Send(message, ack))
                .map_err(|_| SocketClosed::abnormal("socket closed"))?;
            done.await
                .unwrap_or_else(|_| Err(SocketClosed::abnormal("socket closed")))
        })
    }

    fn receive(&self) -> BoxFuture<'_, Result<Message, SocketClosed>> {
        Box::pin(async move {
            self.inbound
                .lock()
                .await
                .recv()
                .await
                .unwrap_or_else(|| Err(SocketClosed::abnormal("socket closed")))
        })
    }

    fn close(&self, code: u16, reason: &str) {
        let _ = self.outbound.send(Outbound::Close(code, reason.to_owned()));
    }
}

/// One end of an in-memory socket pair, for tests.
pub struct MemorySocket {
    tx: Mutex<Option<mpsc::UnboundedSender<Result<Message, SocketClosed>>>>,
    rx: Mutex<mpsc::UnboundedReceiver<Result<Message, SocketClosed>>>,
    peer_tx: mpsc::UnboundedSender<Result<Message, SocketClosed>>,
    own_tx: mpsc::UnboundedSender<Result<Message, SocketClosed>>,
}

impl MemorySocket {
    pub fn pair() -> (Arc<Self>, Arc<Self>) {
        let (a_tx, a_rx) = mpsc::unbounded_channel();
        let (b_tx, b_rx) = mpsc::unbounded_channel();
        let a = Arc::new(Self {
            tx: Mutex::new(Some(b_tx.clone())),
            rx: Mutex::new(a_rx),
            peer_tx: b_tx.clone(),
            own_tx: a_tx.clone(),
        });
        let b = Arc::new(Self {
            tx: Mutex::new(Some(a_tx.clone())),
            rx: Mutex::new(b_rx),
            peer_tx: a_tx,
            own_tx: b_tx,
        });
        (a, b)
    }
}

impl Socket for MemorySocket {
    fn send(&self, message: Message) -> BoxFuture<'_, Result<(), SocketClosed>> {
        Box::pin(async move {
            match &*self.tx.lock().await {
                Some(tx) => tx
                    .send(Ok(message))
                    .map_err(|_| SocketClosed::abnormal("peer gone")),
                None => Err(SocketClosed::abnormal("socket closed")),
            }
        })
    }

    fn receive(&self) -> BoxFuture<'_, Result<Message, SocketClosed>> {
        Box::pin(async move {
            self.rx
                .lock()
                .await
                .recv()
                .await
                .unwrap_or_else(|| Err(SocketClosed::abnormal("peer gone")))
        })
    }

    fn close(&self, code: u16, reason: &str) {
        if let Ok(mut tx) = self.tx.try_lock() {
            tx.take();
        }
        let _ = self.peer_tx.send(Err(SocketClosed {
            code,
            reason: reason.to_owned(),
            remote: true,
        }));
        let _ = self.own_tx.send(Err(SocketClosed {
            code,
            reason: reason.to_owned(),
            remote: false,
        }));
    }
}
