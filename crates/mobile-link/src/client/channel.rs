//! One authenticated E2EE v2 socket. Requests wait in a bounded outbox as
//! plaintext and are sealed only when the writer takes them for the socket,
//! so a request that expires or is dropped before it is sent leaves no gap in
//! the frame counters. Replies (text, or binary frames reassembled) are routed
//! by request id.
use super::error::LinkError;
use super::socket::{close_code, Message, Socket, SocketClosed};
use super::wire::{Reply, ReplyAssembly};
use crate::wire::{self, binary, ErrorCode, RequestParams};
use crate::{Framer, Kind, FRAME_OVERHEAD};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch, Notify};
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// The link's memory bounds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkLimits {
    /// Bytes admitted to the outbox and not yet taken by the writer. A single
    /// larger item (an upload) is admitted alone into an empty outbox.
    pub max_queued_bytes: usize,
    /// `request` calls admitted and not yet answered; the host runs at most
    /// this many per connection, so further ones wait here for a slot. Other
    /// methods (the liveness probe, unsubscribe) never wait for one.
    pub max_concurrent_requests: usize,
    /// Events one subscription holds for a slow reader; past either bound the
    /// subscription starts over from a fresh snapshot.
    pub subscription_events: usize,
    pub subscription_bytes: usize,
    /// Largest stream message joined from parts (the host's own bound).
    pub stream_message_bytes: usize,
}

impl Default for LinkLimits {
    fn default() -> Self {
        Self {
            max_queued_bytes: 4 * 1024 * 1024,
            max_concurrent_requests: 8,
            subscription_events: 2048,
            subscription_bytes: 8 * 1024 * 1024,
            stream_message_bytes: 64 * 1024 * 1024,
        }
    }
}

/// Why an authenticated channel ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ChannelEnd {
    /// This side closed it (stop, watchdog, reconnect).
    Local,
    /// The socket ended from the other side or the network.
    Socket(SocketClosed),
    /// The host answered a request with `unauthorized`: counts as a rejection.
    Rejected,
    /// Five frames in a row did not open.
    TooManyDecryptionFailures,
}

/// The host listener's message limit; a larger frame would close the connection.
const MAX_OUTBOUND_MESSAGE_BYTES: usize = 1024 * 1024;
/// The host's cap on one upload (`MAX_IMAGE_UPLOAD_BYTES`).
pub(crate) const MAX_UPLOAD_BYTES: usize = 20 * 1024 * 1024;
const MAX_CONSECUTIVE_DECRYPTION_FAILURES: u8 = 5;

struct Outgoing {
    id: String,
    /// A `request` holds a slot until it is answered.
    holds_slot: bool,
    frames: Vec<(Kind, Vec<u8>)>,
}

impl Outgoing {
    fn bytes(&self) -> usize {
        self.frames.iter().map(|(_, p)| p.len()).sum()
    }
}

/// How a response stream ended, read once its sender is gone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StreamError {
    Link(LinkError),
    /// The reader fell `subscription_events` behind.
    Overflow,
}

struct StreamSender {
    tx: mpsc::Sender<Value>,
    end: Arc<Mutex<Option<StreamError>>>,
}

impl StreamSender {
    fn fail(self, error: StreamError) {
        *self.end.lock().unwrap() = Some(error);
    }
}

/// The responses of one streaming request (`streaming:true`), until a final
/// response, an error, or the channel's end. Dropping it releases the request.
pub(crate) struct ResponseStream {
    id: String,
    rx: mpsc::Receiver<Value>,
    end: Arc<Mutex<Option<StreamError>>>,
    channel: Weak<Inner>,
}

impl ResponseStream {
    /// The next response; `Ok(None)` when the stream finished normally.
    pub async fn next(&mut self) -> Result<Option<Value>, StreamError> {
        match self.rx.recv().await {
            Some(v) => Ok(Some(v)),
            None => match self.end.lock().unwrap().clone() {
                Some(error) => Err(error),
                None => Ok(None),
            },
        }
    }
}

impl Drop for ResponseStream {
    fn drop(&mut self) {
        if let Some(inner) = self.channel.upgrade() {
            let mut state = inner.state.lock().unwrap();
            state.streams.remove(&self.id);
            inner.withdraw(&mut state, &self.id);
        }
    }
}

struct State {
    framer: Framer,
    /// Waiting for room, in order.
    admission: VecDeque<Outgoing>,
    /// Admitted, waiting for the writer, in order.
    queue: VecDeque<Outgoing>,
    queued_bytes: usize,
    slots: HashSet<String>,
    request_count: u64,
    pending: HashMap<String, oneshot::Sender<Result<Reply, LinkError>>>,
    streams: HashMap<String, StreamSender>,
    assemblies: HashMap<String, ReplyAssembly>,
    decryption_failures: u8,
    last_received: Instant,
    end: Option<ChannelEnd>,
    tasks: Vec<JoinHandle<()>>,
}

struct Inner {
    socket: Arc<dyn Socket>,
    device_token: String,
    limits: LinkLimits,
    state: Mutex<State>,
    writer_wake: Arc<Notify>,
    ended: watch::Sender<Option<ChannelEnd>>,
}

#[derive(Clone)]
pub(crate) struct Channel {
    inner: Arc<Inner>,
}

impl Channel {
    pub fn spawn(
        socket: Arc<dyn Socket>,
        framer: Framer,
        device_token: String,
        limits: LinkLimits,
    ) -> Self {
        let inner = Arc::new(Inner {
            socket,
            device_token,
            limits,
            state: Mutex::new(State {
                framer,
                admission: VecDeque::new(),
                queue: VecDeque::new(),
                queued_bytes: 0,
                slots: HashSet::new(),
                request_count: 0,
                pending: HashMap::new(),
                streams: HashMap::new(),
                assemblies: HashMap::new(),
                decryption_failures: 0,
                last_received: Instant::now(),
                end: None,
                tasks: Vec::new(),
            }),
            writer_wake: Arc::new(Notify::new()),
            ended: watch::channel(None).0,
        });
        let writer = tokio::spawn(Inner::write_loop(
            Arc::downgrade(&inner),
            inner.writer_wake.clone(),
        ));
        let reader = tokio::spawn(Inner::read_loop(Arc::downgrade(&inner)));
        inner.state.lock().unwrap().tasks = vec![writer, reader];
        Self { inner }
    }

    pub fn same(&self, other: &Channel) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// Sends one request and waits for its text result.
    pub async fn request(
        &self,
        method: &str,
        params: &Value,
        timeout: Duration,
    ) -> Result<Value, LinkError> {
        match self.call(method, params, timeout).await? {
            Reply::Text(result) => Ok(result),
            Reply::Binary(_) => Err(LinkError::MalformedResponse(format!(
                "{method} answered in binary frames"
            ))),
        }
    }

    /// Sends one request and waits for its reply, text or binary.
    pub async fn call(
        &self,
        method: &str,
        params: &Value,
        timeout: Duration,
    ) -> Result<Reply, LinkError> {
        self.exchange(timeout, method == wire::method::REQUEST, |id| {
            Ok(vec![(
                Kind::Text,
                text_payload(self.inner.envelope(id, method, params))?,
            )])
        })
        .await
    }

    /// Sends a `request` whose body travels in binary frames.
    pub async fn upload(
        &self,
        params: &RequestParams,
        body: &[u8],
        timeout: Duration,
    ) -> Result<Reply, LinkError> {
        if body.len() > MAX_UPLOAD_BYTES {
            return Err(LinkError::RequestTooLarge);
        }
        let first = binary::upload_envelope(&self.inner.device_token, params);
        self.exchange(timeout, true, |id| {
            Ok(binary::frames(id, first, body)
                .into_iter()
                .map(|frame| (Kind::Binary, frame))
                .collect())
        })
        .await
    }

    /// Queues the frames `build` makes for a fresh id and waits for the reply
    /// under that id. `timeout` covers waiting for room, for the socket and for
    /// the answer; dropping the future withdraws the request.
    async fn exchange(
        &self,
        timeout: Duration,
        holds_slot: bool,
        build: impl FnOnce(&str) -> Result<Vec<(Kind, Vec<u8>)>, LinkError>,
    ) -> Result<Reply, LinkError> {
        let (id, reply) = {
            let mut state = self.inner.state.lock().unwrap();
            if state.end.is_some() {
                return Err(LinkError::Disconnected);
            }
            let id = next_id(&mut state);
            let frames = build(&id)?;
            let (tx, rx) = oneshot::channel();
            state.pending.insert(id.clone(), tx);
            state.admission.push_back(Outgoing {
                id: id.clone(),
                holds_slot,
                frames,
            });
            self.inner.admit(&mut state);
            (id, rx)
        };
        let _withdraw = Withdraw {
            channel: Arc::downgrade(&self.inner),
            id,
        };
        match tokio::time::timeout(timeout, reply).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(LinkError::Disconnected),
            Err(_) => Err(LinkError::Timeout),
        }
    }

    /// Sends a request whose responses stream until a final response.
    pub fn open_stream(&self, method: &str, params: &Value) -> Result<ResponseStream, LinkError> {
        let mut state = self.inner.state.lock().unwrap();
        if state.end.is_some() {
            return Err(LinkError::Disconnected);
        }
        let id = next_id(&mut state);
        let payload = text_payload(self.inner.envelope(&id, method, params))?;
        let (tx, rx) = mpsc::channel(self.inner.limits.subscription_events.max(1));
        let end = Arc::new(Mutex::new(None));
        state.streams.insert(
            id.clone(),
            StreamSender {
                tx,
                end: end.clone(),
            },
        );
        state.admission.push_back(Outgoing {
            id: id.clone(),
            holds_slot: false,
            frames: vec![(Kind::Text, payload)],
        });
        self.inner.admit(&mut state);
        Ok(ResponseStream {
            id,
            rx,
            end,
            channel: Arc::downgrade(&self.inner),
        })
    }

    /// Closes the socket and ends the channel; in-flight calls fail with `Disconnected`.
    pub fn close(&self, code: u16, reason: &str) {
        let mut state = self.inner.state.lock().unwrap();
        if state.end.is_none() {
            self.inner.socket.close(code, reason);
            self.inner.finish(&mut state, ChannelEnd::Local);
        }
    }

    pub fn end(&self) -> Option<ChannelEnd> {
        self.inner.state.lock().unwrap().end.clone()
    }

    /// Waits until the channel has ended and returns why.
    pub async fn ended(&self) -> ChannelEnd {
        let mut rx = self.inner.ended.subscribe();
        let end = rx
            .wait_for(Option::is_some)
            .await
            .expect("the channel owns its sender");
        end.clone().expect("waited for an end")
    }

    pub fn last_received(&self) -> Instant {
        self.inner.state.lock().unwrap().last_received
    }
}

struct Withdraw {
    channel: Weak<Inner>,
    id: String,
}

impl Drop for Withdraw {
    fn drop(&mut self) {
        if let Some(inner) = self.channel.upgrade() {
            let mut state = inner.state.lock().unwrap();
            state.pending.remove(&self.id);
            state.assemblies.remove(&self.id);
            inner.withdraw(&mut state, &self.id);
        }
    }
}

fn next_id(state: &mut State) -> String {
    state.request_count += 1;
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("rpc-{}-{ms}", state.request_count)
}

/// A text request, refused when its sealed frame could not fit the host's limit.
fn text_payload(payload: Vec<u8>) -> Result<Vec<u8>, LinkError> {
    let encoded = (payload.len() + FRAME_OVERHEAD).div_ceil(3) * 4;
    if encoded > MAX_OUTBOUND_MESSAGE_BYTES {
        return Err(LinkError::RequestTooLarge);
    }
    Ok(payload)
}

fn canonical_base64(text: &str) -> Option<Vec<u8>> {
    let bytes = STANDARD.decode(text).ok()?;
    (STANDARD.encode(&bytes) == text).then_some(bytes)
}

impl Inner {
    /// The request envelope of call `id`.
    fn envelope(&self, id: &str, method: &str, params: &Value) -> Vec<u8> {
        wire::Request {
            id: id.to_owned(),
            device_token: self.device_token.clone(),
            method: method.to_owned(),
            params: params.clone(),
        }
        .to_json()
    }

    /// Moves waiting items into the outbox in order while there are bytes for
    /// them, and wakes the writer. A request without a free slot keeps waiting
    /// and lets later items pass; bytes are admitted strictly in order.
    fn admit(&self, state: &mut State) {
        let mut index = 0;
        while index < state.admission.len() {
            let next = &state.admission[index];
            if next.holds_slot && state.slots.len() >= self.limits.max_concurrent_requests {
                index += 1;
                continue;
            }
            if !state.queue.is_empty()
                && state.queued_bytes + next.bytes() > self.limits.max_queued_bytes
            {
                break;
            }
            let item = state.admission.remove(index).expect("index is in range");
            if item.holds_slot {
                state.slots.insert(item.id.clone());
            }
            state.queued_bytes += item.bytes();
            state.queue.push_back(item);
        }
        if !state.queue.is_empty() {
            self.writer_wake.notify_one();
        }
    }

    /// Removes an item that has not reached the writer (it never gets a
    /// counter) and releases its slot.
    fn withdraw(&self, state: &mut State, id: &str) {
        state.slots.remove(id);
        state.admission.retain(|item| item.id != id);
        if let Some(index) = state.queue.iter().position(|item| item.id == id) {
            let item = state.queue.remove(index).expect("index is in range");
            state.queued_bytes -= item.bytes();
        }
        self.admit(state);
    }

    fn resolve(&self, state: &mut State, id: &str, result: Result<Reply, LinkError>) {
        state.assemblies.remove(id);
        if let Some(tx) = state.pending.remove(id) {
            let _ = tx.send(result);
        }
        self.withdraw(state, id);
    }

    /// The writer's next frames, sealed now so counters reach the wire in order.
    fn take_next(&self, state: &mut State) -> Option<Vec<Message>> {
        while let Some(item) = state.queue.pop_front() {
            state.queued_bytes -= item.bytes();
            let sealed: Result<Vec<Message>, LinkError> =
                item.frames
                    .iter()
                    .map(|(kind, payload)| {
                        let frame = state.framer.seal(*kind, payload).map_err(|_| {
                            LinkError::MalformedResponse("counter exhausted".into())
                        })?;
                        Ok(match kind {
                            Kind::Text => Message::Text(STANDARD.encode(frame)),
                            Kind::Binary => Message::Binary(frame),
                        })
                    })
                    .collect();
            self.admit(state);
            match sealed {
                Ok(messages) => return Some(messages),
                Err(error) => self.resolve(state, &item.id, Err(error)),
            }
        }
        None
    }

    /// Holds the channel only while it has frames to write, so an idle writer
    /// never keeps a dropped channel alive.
    async fn write_loop(inner: Weak<Inner>, wake: Arc<Notify>) {
        loop {
            let Some(this) = inner.upgrade() else { return };
            let messages = {
                let mut state = this.state.lock().unwrap();
                if state.end.is_some() {
                    return;
                }
                this.take_next(&mut state)
            };
            match messages {
                Some(messages) => {
                    for message in messages {
                        if let Err(closed) = this.socket.send(message).await {
                            let mut state = this.state.lock().unwrap();
                            this.finish(&mut state, ChannelEnd::Socket(closed));
                            return;
                        }
                    }
                }
                None => {
                    drop(this);
                    wake.notified().await;
                }
            }
        }
    }

    async fn read_loop(inner: Weak<Inner>) {
        let Some(socket) = inner.upgrade().map(|this| this.socket.clone()) else {
            return;
        };
        loop {
            let received = socket.receive().await;
            let Some(this) = inner.upgrade() else { return };
            let mut state = this.state.lock().unwrap();
            match received {
                Ok(message) => this.handle(&mut state, message),
                Err(closed) => {
                    this.finish(&mut state, ChannelEnd::Socket(closed));
                    return;
                }
            }
            if state.end.is_some() {
                return;
            }
        }
    }

    fn handle(&self, state: &mut State, message: Message) {
        if state.end.is_some() {
            return;
        }
        let (kind, frame) = match message {
            Message::Text(text) => (Kind::Text, canonical_base64(&text)),
            Message::Binary(bytes) => (Kind::Binary, Some(bytes)),
        };
        let payload = frame.and_then(|frame| state.framer.open(kind, &frame).ok());
        let Some(payload) = payload else {
            state.decryption_failures += 1;
            if state.decryption_failures >= MAX_CONSECUTIVE_DECRYPTION_FAILURES {
                self.socket.close(
                    close_code::TOO_MANY_DECRYPTION_FAILURES,
                    "Too many decryption failures",
                );
                self.finish(state, ChannelEnd::TooManyDecryptionFailures);
            }
            return;
        };
        state.decryption_failures = 0;
        state.last_received = Instant::now();
        match kind {
            Kind::Binary => self.receive_binary(state, &payload),
            Kind::Text => {
                if let Ok(reply) = wire::Reply::parse(&payload) {
                    self.route(state, reply);
                }
            }
        }
    }

    /// One frame of a binary reply. Frames for calls no longer waiting are
    /// dropped; a broken sequence fails its call.
    fn receive_binary(&self, state: &mut State, payload: &[u8]) {
        let Ok((header, chunk)) = binary::decode(payload) else {
            return;
        };
        let Ok(binary::Position { id, seq, is_final }) = binary::position(&header) else {
            return;
        };
        if !state.pending.contains_key(&id) {
            return;
        }
        let step = if seq == 0 {
            if state.assemblies.contains_key(&id) {
                Err(LinkError::MalformedResponse(format!(
                    "binary reply {id} restarted"
                )))
            } else {
                ReplyAssembly::first(header, chunk, is_final)
            }
        } else {
            match state.assemblies.remove(&id) {
                Some(mut assembly) => assembly.append(seq, chunk, is_final).map(|()| assembly),
                None => Err(LinkError::MalformedResponse(format!(
                    "binary reply {id} without its first frame"
                ))),
            }
        };
        match step {
            Ok(assembly) if assembly.is_complete() => {
                self.resolve(state, &id, Ok(Reply::Binary(assembly.into_reply())))
            }
            Ok(assembly) => {
                state.assemblies.insert(id, assembly);
            }
            Err(error) => self.resolve(state, &id, Err(error)),
        }
    }

    fn route(&self, state: &mut State, reply: wire::Reply) {
        let unauthorized = reply
            .error
            .as_ref()
            .is_some_and(|error| error.is(ErrorCode::Unauthorized));
        self.deliver(state, reply);
        if unauthorized {
            // The host no longer accepts this token: end the channel, count a rejection.
            self.socket.close(close_code::NORMAL, "Unauthorized");
            self.finish(state, ChannelEnd::Rejected);
        }
    }

    fn deliver(&self, state: &mut State, reply: wire::Reply) {
        let (id, streaming) = (reply.id.clone(), reply.streaming);
        if state.pending.contains_key(&id) {
            let result = reply.outcome().map(Reply::Text).map_err(LinkError::Rpc);
            self.resolve(state, &id, result);
            return;
        }
        let Some(stream) = state.streams.remove(&id) else {
            return;
        };
        match reply.outcome() {
            Ok(value) => match stream.tx.try_send(value) {
                Ok(()) if streaming => {
                    state.streams.insert(id, stream);
                }
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(_)) => stream.fail(StreamError::Overflow),
                Err(mpsc::error::TrySendError::Closed(_)) => {}
            },
            Err(error) => stream.fail(StreamError::Link(LinkError::Rpc(error))),
        }
    }

    fn finish(&self, state: &mut State, reason: ChannelEnd) {
        if state.end.is_some() {
            return;
        }
        state.end = Some(reason.clone());
        self.socket.close(close_code::NORMAL, "Closed");
        state.admission.clear();
        state.queue.clear();
        state.queued_bytes = 0;
        state.slots.clear();
        for (_, tx) in state.pending.drain() {
            let _ = tx.send(Err(LinkError::Disconnected));
        }
        state.assemblies.clear();
        for (_, stream) in state.streams.drain() {
            stream.fail(StreamError::Link(LinkError::Disconnected));
        }
        for task in state.tasks.drain(..) {
            task.abort();
        }
        self.writer_wake.notify_one();
        self.ended.send_replace(Some(reason));
    }
}

/// A channel nobody holds any more ends its socket and lets its tasks go.
impl Drop for Inner {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap();
        if state.end.is_none() {
            self.socket.close(close_code::NORMAL, "Client closed");
        }
        self.writer_wake.notify_one();
    }
}
