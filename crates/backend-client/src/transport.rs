//! [`ui_core::host::Transport`] for a backend server reached over the
//! network (the desktop's managed loopback server, a test fixture): HTTP through reqwest and feeds through WebSocket, both
//! carrying the sidecar bearer. Paths are validated as relative backend paths
//! before anything is sent. Deadlines, reconnects and retries belong to the
//! shared drivers; this adapter never retries.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use futures::stream::{SplitSink, SplitStream};
use futures::{SinkExt as _, Stream, StreamExt as _};
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::Message;
use ui_core::host::{
    validate_path_and_query, FeedFrame, Handle, HostError, HostFuture, HostStream, Method, Request,
    Response, Transport,
};

use crate::traffic::Socket;
type SocketSink = Rc<futures::lock::Mutex<SplitSink<Socket, Message>>>;

/// The fixed feedback endpoint. Feedback never carries backend credentials.
use server_contract::{FeedbackRequest, FEEDBACK_ENDPOINT};
const FEEDBACK_TIMEOUT: Duration = Duration::from_secs(15);

pub struct HttpTransport {
    base_url: String,
    authorization: Option<String>,
    http: reqwest::Client,
    feedback_endpoint: String,
    sinks: Rc<RefCell<HashMap<u64, SocketSink>>>,
    next_handle: Cell<u64>,
}

impl HttpTransport {
    /// A backend restart may reuse the exact same URL with a fresh bearer.
    pub fn matches_current_auth(&self, url: &str) -> bool {
        self.authorization == crate::auth::authorization_for_url(url)
    }

    /// Transport authenticated with the bearer registered for this exact origin.
    pub fn new(base_url: impl Into<String>) -> Self {
        let base_url = base_url.into();
        let authorization = crate::auth::authorization_for_url(&base_url);
        Self::with_endpoints(base_url, authorization.as_deref(), FEEDBACK_ENDPOINT)
    }

    /// Transport with an explicit bearer and feedback endpoint, for fixtures
    /// that capture what goes on the wire.
    pub fn with_endpoints(
        base_url: impl Into<String>,
        authorization: Option<&str>,
        feedback_endpoint: impl Into<String>,
    ) -> Self {
        let base_url = base_url.into();
        let authorization = authorization.map(str::to_owned);
        let feedback_endpoint = feedback_endpoint.into();
        let mut headers = reqwest::header::HeaderMap::new();
        if let Some(value) = &authorization {
            headers.insert(
                reqwest::header::AUTHORIZATION,
                reqwest::header::HeaderValue::from_str(value)
                    .expect("generated sidecar bearer is a valid header"),
            );
        }
        // Keep-alive retention is bounded so bursts do not leave every
        // connection they opened idle for 90 seconds.
        let http = reqwest::Client::builder()
            .pool_max_idle_per_host(8)
            .default_headers(headers)
            .build()
            .expect("reqwest client");
        Self {
            base_url,
            authorization,
            http,
            feedback_endpoint,
            sinks: Rc::default(),
            next_handle: Cell::new(1),
        }
    }

    fn url(&self, path_and_query: &str) -> Result<String, HostError> {
        validate_path_and_query(path_and_query)?;
        Ok(format!("{}{path_and_query}", self.base_url))
    }

    fn websocket_url(&self, path_and_query: &str) -> Result<String, HostError> {
        validate_path_and_query(path_and_query)?;
        Ok(format!(
            "{}{path_and_query}",
            backend_protocol::stream::websocket_base(&self.base_url)
        ))
    }

    fn open_socket(&self, path_and_query: String) -> HostFuture<Socket> {
        let url = self.websocket_url(&path_and_query);
        let authorization = self.authorization.clone();
        Box::pin(async move {
            let url = url?;
            let mut request = url
                .as_str()
                .into_client_request()
                .map_err(|error| HostError::InvalidInput(format!("{url}: {error}")))?;
            if let Some(value) = authorization {
                let value = value
                    .parse()
                    .map_err(|_| HostError::InvalidInput("invalid authorization".into()))?;
                request.headers_mut().insert(
                    tokio_tungstenite::tungstenite::http::header::AUTHORIZATION,
                    value,
                );
            }
            let (socket, _response) = crate::traffic::connect_async(request)
                .await
                .map_err(|error| HostError::Io(format!("connect {url}: {error}")))?;
            Ok(socket)
        })
    }
}

pub(crate) fn reqwest_method(method: Method) -> reqwest::Method {
    match method {
        Method::Get => reqwest::Method::GET,
        Method::Post => reqwest::Method::POST,
        Method::Put => reqwest::Method::PUT,
        Method::Patch => reqwest::Method::PATCH,
        Method::Delete => reqwest::Method::DELETE,
    }
}

pub(crate) async fn read_response(response: reqwest::Response) -> Result<Response, HostError> {
    let header = |name| {
        response
            .headers()
            .get(name)
            .and_then(|value: &reqwest::header::HeaderValue| value.to_str().ok())
            .map(str::to_owned)
    };
    let status = response.status().as_u16();
    let content_type = header(reqwest::header::CONTENT_TYPE);
    let revision = header(reqwest::header::ETAG);
    let body = response
        .bytes()
        .await
        .map_err(|error| HostError::Io(error.to_string()))?
        .to_vec();
    Ok(Response {
        status,
        content_type,
        revision,
        body,
    })
}

/// Frames of one socket. A normal close ends the stream; any other close, an
/// end without a close frame, or a read error is reported once before the
/// end, so drivers can tell "finished" from "dropped".
fn feed_frames(read: SplitStream<Socket>) -> impl Stream<Item = Result<FeedFrame, HostError>> {
    futures::stream::unfold(Some(read), |read| async move {
        let mut read = read?;
        loop {
            let item = match read.next().await {
                Some(Ok(Message::Text(text))) => Ok(FeedFrame::Text(text.to_string())),
                Some(Ok(Message::Binary(bytes))) => Ok(FeedFrame::Binary(bytes.to_vec())),
                Some(Ok(Message::Close(frame))) => {
                    if frame.is_some_and(|frame| frame.code == CloseCode::Normal) {
                        return None;
                    }
                    return Some((Err(HostError::Disconnected), None));
                }
                Some(Ok(_)) => continue,
                Some(Err(error)) => return Some((Err(HostError::Io(error.to_string())), None)),
                None => return Some((Err(HostError::Disconnected), None)),
            };
            return Some((item, Some(read)));
        }
    })
}

/// A bidirectional connection's inbound frames; dropping it releases the
/// connection's handle and closes the socket.
struct ConnectionFrames {
    frames: HostStream<FeedFrame>,
    handle: u64,
    sinks: Rc<RefCell<HashMap<u64, SocketSink>>>,
}

impl Stream for ConnectionFrames {
    type Item = Result<FeedFrame, HostError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.frames.as_mut().poll_next(cx)
    }
}

impl Drop for ConnectionFrames {
    fn drop(&mut self) {
        self.sinks.borrow_mut().remove(&self.handle);
    }
}

impl Transport for HttpTransport {
    fn request(&self, request: Request) -> HostFuture<Response> {
        let url = self.url(&request.path_and_query);
        let http = self.http.clone();
        Box::pin(async move {
            let mut builder = http.request(reqwest_method(request.method), url?);
            if let Some(content_type) = request.content_type {
                builder = builder.header(reqwest::header::CONTENT_TYPE, content_type);
            }
            if !request.body.is_empty() {
                builder = builder.body(request.body);
            }
            let response = builder
                .send()
                .await
                .map_err(|error| HostError::Io(error.to_string()))?;
            let response = read_response(response).await?;
            crate::traffic::record_response(&request.path_and_query, response.body.len());
            Ok(response)
        })
    }

    fn subscribe(&self, path_and_query: String) -> HostFuture<HostStream<FeedFrame>> {
        let socket = self.open_socket(path_and_query);
        Box::pin(async move {
            let (_write, read) = socket.await?.split();
            Ok(Box::pin(feed_frames(read)) as HostStream<FeedFrame>)
        })
    }

    fn send(&self, subscription: Handle, frame: FeedFrame) -> HostFuture<()> {
        let sink = self.sinks.borrow().get(&subscription.0).cloned();
        Box::pin(async move {
            let sink = sink.ok_or(HostError::Disconnected)?;
            let message = match frame {
                FeedFrame::Text(text) => Message::Text(text),
                FeedFrame::Binary(bytes) => Message::Binary(bytes),
            };
            let mut sink = sink.lock().await;
            let sent = sink.send(message).await;
            sent.map_err(|error| HostError::Io(error.to_string()))
        })
    }

    fn connect(&self, path_and_query: String) -> HostFuture<(Handle, HostStream<FeedFrame>)> {
        let socket = self.open_socket(path_and_query);
        let sinks = self.sinks.clone();
        let handle = self.next_handle.get();
        self.next_handle.set(handle + 1);
        Box::pin(async move {
            let (write, read) = socket.await?.split();
            sinks
                .borrow_mut()
                .insert(handle, Rc::new(futures::lock::Mutex::new(write)));
            let frames = ConnectionFrames {
                frames: Box::pin(feed_frames(read)),
                handle,
                sinks,
            };
            Ok((Handle(handle), Box::pin(frames) as HostStream<FeedFrame>))
        })
    }

    fn asset(&self, path_and_query: String) -> HostFuture<Response> {
        self.request(Request {
            method: Method::Get,
            path_and_query,
            content_type: None,
            body: Vec::new(),
        })
    }

    fn submit_feedback(&self, payload: serde_json::Value) -> HostFuture<Response> {
        let endpoint = self.feedback_endpoint.clone();
        Box::pin(async move {
            let payload: FeedbackRequest = serde_json::from_value(payload)
                .map_err(|error| HostError::InvalidInput(error.to_string()))?;
            // A separate client: the default one carries the sidecar bearer.
            let response = reqwest::Client::new()
                .post(endpoint)
                .timeout(FEEDBACK_TIMEOUT)
                .json(&payload)
                .send()
                .await
                .map_err(|error| HostError::Io(error.to_string()))?;
            read_response(response).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn one_shot_http_server(
        status: &'static str,
        detail: &'static str,
    ) -> (
        String,
        tokio::sync::oneshot::Receiver<String>,
        tokio::task::JoinHandle<()>,
    ) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/feedback", listener.local_addr().unwrap());
        let (request_tx, request_rx) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0_u8; 2048];
            loop {
                let read = stream.read(&mut chunk).await.unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
                let Some(headers_end) = request.windows(4).position(|part| part == b"\r\n\r\n")
                else {
                    continue;
                };
                let headers_end = headers_end + 4;
                let headers = String::from_utf8_lossy(&request[..headers_end]);
                let content_length = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                if request.len() >= headers_end + content_length {
                    break;
                }
            }
            let _ = request_tx.send(String::from_utf8_lossy(&request).into_owned());
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{detail}",
                detail.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        });
        (endpoint, request_rx, task)
    }

    /// Feedback goes to its endpoint without backend credentials and reports
    /// success, a retryable failure and being offline, with no hidden queue.
    #[tokio::test]
    async fn feedback_reports_success_retryable_failure_and_offline() {
        let payload = serde_json::json!({
            "category": "bug",
            "message": "visible message",
            "diagnostics": {"backendState": "ready"},
        });
        let (failure_url, failure_request, failure_task) =
            one_shot_http_server("503 Service Unavailable", "try later").await;
        let failed =
            HttpTransport::with_endpoints("http://127.0.0.1:9", Some("Bearer secret"), failure_url)
                .submit_feedback(payload.clone())
                .await
                .unwrap();
        assert_eq!(
            (failed.status, failed.body.as_slice()),
            (503, b"try later".as_slice())
        );
        let failed_request = failure_request.await.unwrap();
        failure_task.await.unwrap();
        assert!(failed_request.contains("\"category\":\"bug\""));
        assert!(failed_request.contains("\"backendState\":\"ready\""));
        assert!(!failed_request
            .to_ascii_lowercase()
            .contains("authorization"));

        let (success_url, success_request, success_task) =
            one_shot_http_server("204 No Content", "").await;
        let sent = HttpTransport::with_endpoints("http://127.0.0.1:9", None, success_url)
            .submit_feedback(payload.clone())
            .await
            .unwrap();
        assert_eq!(sent.status, 204);
        let _ = success_request.await.unwrap();
        success_task.await.unwrap();

        let offline = HttpTransport::with_endpoints(
            "http://127.0.0.1:9",
            None,
            "http://127.0.0.1:1/feedback",
        )
        .submit_feedback(payload)
        .await;
        assert!(offline.is_err());
    }

    #[test]
    fn absolute_and_ambiguous_paths_never_reach_the_network() {
        let transport = HttpTransport::with_endpoints("http://127.0.0.1:9", None, "");
        for path in ["http://evil/rpc", "//evil/rpc", "rpc/projects", "/rpc#x"] {
            assert!(matches!(
                transport.url(path),
                Err(HostError::InvalidInput(_))
            ));
            assert!(matches!(
                transport.websocket_url(path),
                Err(HostError::InvalidInput(_))
            ));
        }
        assert_eq!(
            transport.url("/rpc/projects?x=1").unwrap(),
            "http://127.0.0.1:9/rpc/projects?x=1"
        );
        assert_eq!(
            transport.websocket_url("/streams/tasks").unwrap(),
            "ws://127.0.0.1:9/streams/tasks"
        );
    }

    #[test]
    fn sending_on_an_unknown_connection_reports_a_disconnect() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let transport = HttpTransport::with_endpoints("http://127.0.0.1:9", None, "");
        let result = runtime.block_on(transport.send(Handle(41), FeedFrame::Text("x".into())));
        assert_eq!(result, Err(HostError::Disconnected));
    }
}
