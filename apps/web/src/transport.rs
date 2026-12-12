//! Backend transport through the page's own `fetch` and `WebSocket`.
//!
//! Every backend path is relative and same-origin: the browser resolves it
//! against the page, and the HttpOnly browser-session cookie the server set
//! during the handoff authenticates it. No credential is visible to, or
//! stored by, this code. A 401 from any backend request or socket upgrade
//! means that session has ended; it is reported once on the host view's
//! event stream as [`SESSION_ENDED_ROUTE`](ui_core::host::SESSION_ENDED_ROUTE).
//!
//! Requests are not retried and not followed through redirects; reconnects,
//! backoff and patch recovery belong to the shared drivers.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use futures::Stream;
use js_sys::{ArrayBuffer, JsString};
use ui_core::host::{
    FeedFrame, Handle, HostError, HostFuture, HostStream, Method, Request, Response, Transport,
    validate_path_and_query,
};
use wasm_bindgen::{JsCast as _, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    AbortController, BinaryType, CloseEvent, MessageEvent, RequestCache, RequestCredentials,
    RequestInit, RequestRedirect, WebSocket,
};

use crate::events::EventHub;
use crate::js::{self, Timeout, ready};

/// The fixed endpoint feedback is posted to, without credentials.
use server_contract::{FEEDBACK_ENDPOINT, FeedbackRequest};
const FEEDBACK_TIMEOUT_MILLISECONDS: i32 = 15_000;

/// Most bytes a socket may hold unsent. A send that would take the browser's
/// `bufferedAmount` past it fails with `Disconnected` and closes the socket,
/// so a stalled connection never grows memory without bound and no frame is
/// silently dropped from the middle of an ordered sequence.
pub const SEND_BUFFER_LIMIT: u64 = 8 * 1024 * 1024;

/// Close code for a socket the client gives up: the browser allows only
/// 1000 and 3000-4999 from script, and the server treats every client close
/// alike.
const NORMAL_CLOSURE: u16 = 1000;

/// Clones share one connection table and handle sequence, so a handle any
/// clone issued is valid, and never reissued, on every other.
#[derive(Clone)]
pub struct WebTransport {
    events: Rc<EventHub>,
    feedback_endpoint: String,
    connections: Rc<RefCell<HashMap<u64, Rc<Socket>>>>,
    last_handle: Rc<Cell<u64>>,
}

impl WebTransport {
    pub(crate) fn new(events: Rc<EventHub>) -> Self {
        Self::with_feedback_endpoint(events, FEEDBACK_ENDPOINT.into())
    }

    fn with_feedback_endpoint(events: Rc<EventHub>, feedback_endpoint: String) -> Self {
        Self {
            events,
            feedback_endpoint,
            connections: Rc::default(),
            last_handle: Rc::default(),
        }
    }

    /// The event stream of the host view this transport serves.
    pub(crate) fn event_hub(&self) -> Rc<EventHub> {
        self.events.clone()
    }

    fn open(&self, path_and_query: String) -> HostFuture<Rc<Socket>> {
        if let Err(error) = validate_path_and_query(&path_and_query) {
            return ready(Err(error));
        }
        let events = self.events.clone();
        Box::pin(async move {
            let socket = Socket::connect(&path_and_query)?;
            if Opened(socket.clone()).await {
                return Ok(socket);
            }
            // Script never sees why an upgrade failed; the same path asked
            // over plain HTTP answers with the status the upgrade got.
            Err(
                match send(Fetch::backend(Method::Get, path_and_query)).await {
                    Ok(response) => upgrade_refusal(response.status, &events),
                    Err(_) => HostError::Disconnected,
                },
            )
        })
    }
}

fn upgrade_refusal(status: u16, events: &EventHub) -> HostError {
    match status {
        401 => {
            events.end_session();
            HostError::Denied
        }
        403 => HostError::Denied,
        // The upgrade failed in transit although the path answers.
        200..=299 | 426 => HostError::Disconnected,
        status => HostError::Io(format!("socket upgrade refused with HTTP {status}")),
    }
}

impl Transport for WebTransport {
    fn request(&self, request: Request) -> HostFuture<Response> {
        if let Err(error) = validate_path_and_query(&request.path_and_query) {
            return ready(Err(error));
        }
        let events = self.events.clone();
        let mut fetch = Fetch::backend(request.method, request.path_and_query);
        fetch.content_type = request.content_type;
        fetch.body = request.body;
        Box::pin(async move {
            let response = send(fetch).await?;
            if response.status == 401 {
                events.end_session();
            }
            Ok(response)
        })
    }

    fn subscribe(&self, path_and_query: String) -> HostFuture<HostStream<FeedFrame>> {
        let socket = self.open(path_and_query);
        Box::pin(async move { Ok(Box::pin(Frames(socket.await?)) as HostStream<FeedFrame>) })
    }

    fn send(&self, subscription: Handle, frame: FeedFrame) -> HostFuture<()> {
        let socket = self.connections.borrow().get(&subscription.0).cloned();
        ready(
            socket
                .ok_or(HostError::Disconnected)
                .and_then(|socket| socket.send(frame)),
        )
    }

    fn connect(&self, path_and_query: String) -> HostFuture<(Handle, HostStream<FeedFrame>)> {
        let socket = self.open(path_and_query);
        let handle = self.last_handle.get() + 1;
        self.last_handle.set(handle);
        let connections = self.connections.clone();
        Box::pin(async move {
            let socket = socket.await?;
            connections.borrow_mut().insert(handle, socket.clone());
            let frames = Connection {
                frames: Frames(socket),
                handle,
                connections,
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
        let payload: FeedbackRequest = match serde_json::from_value(payload) {
            Ok(payload) => payload,
            Err(error) => return ready(Err(HostError::InvalidInput(error.to_string()))),
        };
        let body = match serde_json::to_vec(&payload) {
            Ok(body) => body,
            Err(error) => return ready(Err(HostError::InvalidInput(error.to_string()))),
        };
        let fetch = Fetch {
            url: self.feedback_endpoint.clone(),
            method: Method::Post,
            content_type: Some("application/json".into()),
            body,
            credentials: RequestCredentials::Omit,
            redirect: RequestRedirect::Follow,
        };
        Box::pin(async move {
            let controller = AbortController::new().map_err(|error| js::host_error(&error))?;
            let timed_out = Rc::new(Cell::new(false));
            let _deadline = Timeout::new(FEEDBACK_TIMEOUT_MILLISECONDS, {
                let controller = controller.clone();
                let timed_out = timed_out.clone();
                move || {
                    timed_out.set(true);
                    controller.abort();
                }
            })?;
            send_with(fetch, controller)
                .await
                .map_err(|error| match error {
                    HostError::Cancelled if timed_out.get() => {
                        HostError::Io("the feedback endpoint did not answer within 15 s".into())
                    }
                    // The browser reports a CORS refusal and a network failure
                    // alike, without detail.
                    HostError::Disconnected => HostError::Io(
                        "the feedback endpoint is unreachable or refused this origin".into(),
                    ),
                    error => error,
                })
        })
    }
}

struct Fetch {
    url: String,
    method: Method,
    content_type: Option<String>,
    body: Vec<u8>,
    credentials: RequestCredentials,
    redirect: RequestRedirect,
}

impl Fetch {
    /// A same-origin backend request carrying the session cookie.
    fn backend(method: Method, path_and_query: String) -> Self {
        Self {
            url: path_and_query,
            method,
            content_type: None,
            body: Vec::new(),
            credentials: RequestCredentials::SameOrigin,
            redirect: RequestRedirect::Error,
        }
    }
}

async fn send(fetch: Fetch) -> Result<Response, HostError> {
    let controller = AbortController::new().map_err(|error| js::host_error(&error))?;
    send_with(fetch, controller).await
}

/// Runs one fetch and reads its whole body. Dropping the future aborts it.
async fn send_with(fetch: Fetch, controller: AbortController) -> Result<Response, HostError> {
    let abort = AbortOnDrop(Some(controller));
    let init = RequestInit::new();
    init.set_method(match fetch.method {
        Method::Get => "GET",
        Method::Post => "POST",
        Method::Put => "PUT",
        Method::Patch => "PATCH",
        Method::Delete => "DELETE",
    });
    init.set_credentials(fetch.credentials);
    init.set_redirect(fetch.redirect);
    init.set_cache(RequestCache::NoStore);
    init.set_signal(abort.0.as_ref().map(AbortController::signal).as_ref());
    if let Some(content_type) = &fetch.content_type {
        let headers = web_sys::Headers::new().map_err(|error| js::host_error(&error))?;
        headers
            .set("content-type", content_type)
            .map_err(|error| HostError::InvalidInput(js::error_message(&error)))?;
        init.set_headers(&headers);
    }
    if !fetch.body.is_empty() {
        init.set_body(&js::bytes_to_js(&fetch.body));
    }
    let response: web_sys::Response =
        JsFuture::from(js::window()?.fetch_with_str_and_init(&fetch.url, &init))
            .await
            .map_err(|error| fetch_error(&error))?
            .unchecked_into();
    let header = |name| response.headers().get(name).ok().flatten();
    let status = response.status();
    let content_type = header("content-type");
    let revision = header("etag");
    let buffer = response
        .array_buffer()
        .map_err(|error| fetch_error(&error))?;
    let body = JsFuture::from(buffer)
        .await
        .map_err(|error| fetch_error(&error))?;
    abort.disarm();
    Ok(Response {
        status,
        content_type,
        revision,
        body: js::bytes_from_js(&body),
    })
}

/// fetch rejects with a `TypeError` when the request never got an answer
/// (network failure, refused redirect, CORS), and with an `AbortError` when
/// aborted.
fn fetch_error(error: &JsValue) -> HostError {
    match js::error_name(error).as_deref() {
        Some("AbortError") => HostError::Cancelled,
        Some("TypeError") => HostError::Disconnected,
        _ => js::host_error(error),
    }
}

struct AbortOnDrop(Option<AbortController>);

impl AbortOnDrop {
    fn disarm(mut self) {
        self.0 = None;
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(controller) = self.0.take() {
            controller.abort();
        }
    }
}

// ---------------------------------------------------------------------------
// Sockets
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Connecting,
    Open,
    /// Closed before it opened: the upgrade was refused or never reached
    /// the server.
    Refused,
    Ended,
}

struct SocketState {
    phase: Phase,
    /// Frames in arrival order, buffered from the moment the socket opens,
    /// so the server's snapshot is the first item whenever the stream is
    /// first polled.
    frames: VecDeque<Result<FeedFrame, HostError>>,
    waker: Option<Waker>,
}

impl SocketState {
    fn wake(&mut self) {
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }

    fn end(&mut self, error: Option<HostError>) {
        if self.phase == Phase::Ended {
            return;
        }
        if let Some(error) = error {
            self.frames.push_back(Err(error));
        }
        self.phase = Phase::Ended;
        self.wake();
    }
}

/// One browser WebSocket. Dropping the last reference removes its listeners
/// and closes it with a normal closure.
struct Socket {
    socket: WebSocket,
    state: Rc<RefCell<SocketState>>,
    _on_open: Closure<dyn FnMut()>,
    _on_message: Closure<dyn FnMut(MessageEvent)>,
    _on_close: Closure<dyn FnMut(CloseEvent)>,
}

impl Socket {
    fn connect(path_and_query: &str) -> Result<Rc<Self>, HostError> {
        let location = js::window()?.location();
        let protocol = location
            .protocol()
            .map_err(|error| js::host_error(&error))?;
        let host = location.host().map_err(|error| js::host_error(&error))?;
        let scheme = if protocol == "https:" { "wss:" } else { "ws:" };
        let socket = WebSocket::new(&format!("{scheme}//{host}{path_and_query}"))
            .map_err(|error| HostError::InvalidInput(js::error_message(&error)))?;
        socket.set_binary_type(BinaryType::Arraybuffer);
        let state = Rc::new(RefCell::new(SocketState {
            phase: Phase::Connecting,
            frames: VecDeque::new(),
            waker: None,
        }));
        let on_open = Closure::<dyn FnMut()>::new({
            let state = state.clone();
            move || {
                let mut state = state.borrow_mut();
                if state.phase == Phase::Connecting {
                    state.phase = Phase::Open;
                    state.wake();
                }
            }
        });
        let on_message = Closure::<dyn FnMut(MessageEvent)>::new({
            let state = state.clone();
            move |event: MessageEvent| {
                let data = event.data();
                let frame = if let Some(text) = data.dyn_ref::<JsString>() {
                    FeedFrame::Text(text.into())
                } else if data.is_instance_of::<ArrayBuffer>() {
                    FeedFrame::Binary(js::bytes_from_js(&data))
                } else {
                    return;
                };
                let mut state = state.borrow_mut();
                if state.phase == Phase::Open {
                    state.frames.push_back(Ok(frame));
                    state.wake();
                }
            }
        });
        let on_close = Closure::<dyn FnMut(CloseEvent)>::new({
            let state = state.clone();
            move |event: CloseEvent| {
                let mut state = state.borrow_mut();
                match state.phase {
                    Phase::Connecting => {
                        state.phase = Phase::Refused;
                        state.wake();
                    }
                    Phase::Open if event.code() == NORMAL_CLOSURE => state.end(None),
                    Phase::Open => state.end(Some(HostError::Disconnected)),
                    Phase::Refused | Phase::Ended => {}
                }
            }
        });
        socket.set_onopen(Some(on_open.as_ref().unchecked_ref()));
        socket.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        socket.set_onclose(Some(on_close.as_ref().unchecked_ref()));
        Ok(Rc::new(Self {
            socket,
            state,
            _on_open: on_open,
            _on_message: on_message,
            _on_close: on_close,
        }))
    }

    /// Sends now, in call order. A frame that would overfill the send buffer
    /// ends the connection instead.
    fn send(&self, frame: FeedFrame) -> Result<(), HostError> {
        if self.state.borrow().phase != Phase::Open || self.socket.ready_state() != WebSocket::OPEN
        {
            return Err(HostError::Disconnected);
        }
        let length = match &frame {
            FeedFrame::Text(text) => text.len(),
            FeedFrame::Binary(bytes) => bytes.len(),
        };
        if u64::from(self.socket.buffered_amount()) + length as u64 > SEND_BUFFER_LIMIT {
            let _ = self
                .socket
                .close_with_code_and_reason(NORMAL_CLOSURE, "send buffer limit");
            self.state.borrow_mut().end(Some(HostError::Disconnected));
            return Err(HostError::Disconnected);
        }
        let sent = match &frame {
            FeedFrame::Text(text) => self.socket.send_with_str(text),
            FeedFrame::Binary(bytes) => self
                .socket
                .send_with_array_buffer_view(&js::bytes_to_js(bytes)),
        };
        sent.map_err(|_| HostError::Disconnected)
    }

    #[cfg(test)]
    fn ready_state(&self) -> u16 {
        self.socket.ready_state()
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.socket.set_onopen(None);
        self.socket.set_onmessage(None);
        self.socket.set_onclose(None);
        if matches!(
            self.socket.ready_state(),
            WebSocket::CONNECTING | WebSocket::OPEN
        ) {
            let _ = self.socket.close_with_code(NORMAL_CLOSURE);
        }
    }
}

/// Resolves `true` once the socket opens, `false` if it closes first.
struct Opened(Rc<Socket>);

impl Future for Opened {
    type Output = bool;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<bool> {
        let mut state = self.0.state.borrow_mut();
        match state.phase {
            Phase::Connecting => {
                state.waker = Some(cx.waker().clone());
                Poll::Pending
            }
            Phase::Open | Phase::Ended => Poll::Ready(true),
            Phase::Refused => Poll::Ready(false),
        }
    }
}

struct Frames(Rc<Socket>);

impl Stream for Frames {
    type Item = Result<FeedFrame, HostError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let mut state = self.0.state.borrow_mut();
        if let Some(item) = state.frames.pop_front() {
            return Poll::Ready(Some(item));
        }
        if state.phase == Phase::Ended {
            return Poll::Ready(None);
        }
        state.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

/// A bidirectional connection's frames; dropping it retires its handle.
struct Connection {
    frames: Frames,
    handle: u64,
    connections: Rc<RefCell<HashMap<u64, Rc<Socket>>>>,
}

impl Stream for Connection {
    type Item = Result<FeedFrame, HostError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.get_mut().frames).poll_next(cx)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.connections.borrow_mut().remove(&self.handle);
    }
}

#[cfg(test)]
mod tests;
