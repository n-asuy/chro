//! The phone's connection to one paired desktop: E2EE v2 over a WebSocket,
//! RPC with ids and timeouts, subscriptions that survive reconnects, the
//! reconnect schedule and the liveness watchdog. The connection loop keeps
//! the link alive until `stop()` or a terminal state.
use super::channel::{Channel, ChannelEnd, LinkLimits, StreamError};
use super::error::LinkError;
use super::socket::{close_code, Connector, Message, Socket, SocketClosed};
use super::subscription::{EventQueue, Pushed, StreamEvent, Subscription};
use super::wire::{malformed, RawRequest, RawResponse};
use crate::wire::{
    self, method, CapabilitiesParams, ErrorCode, SubscribeParams, SubscriptionEvent,
    UnsubscribeParams,
};
use crate::{Context, Endpoint, Framer, HandshakeError, Initiator};
use rand::RngCore;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::{watch, Notify};
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// Where and to whom the link connects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkHost {
    pub endpoint: Endpoint,
    /// The host's X25519 key from the QR; `e2ee_ready` must carry exactly this key.
    pub public_key: [u8; 32],
    pub context: Context,
}

impl LinkHost {
    pub fn direct(endpoint: Endpoint, public_key: [u8; 32]) -> Self {
        Self {
            endpoint,
            public_key,
            context: Context::direct(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkState {
    Idle,
    Connecting {
        attempt: u32,
    },
    Connected,
    /// Waiting `delay` before the next attempt, after `failures` failed ones in a row.
    Waiting {
        failures: u32,
        delay: Duration,
    },
    /// Rejected `max_rejections` times in a row; reconnecting stopped.
    AuthFailed,
    /// The desktop speaks another `apiGeneration`; reconnecting stopped.
    Incompatible,
    Stopped,
}

impl LinkState {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::AuthFailed | Self::Incompatible | Self::Stopped)
    }

    fn terminal_error(&self) -> Option<LinkError> {
        match self {
            Self::AuthFailed => Some(LinkError::AuthFailed),
            Self::Incompatible => Some(LinkError::IncompatibleApi),
            Self::Stopped => Some(LinkError::Stopped),
            _ => None,
        }
    }
}

/// Delays between connection attempts: 0.5, 1, 2, 4, 8, 15, 30, 60 s, then
/// 60 s until the twelfth failure and 90 s after it. Restarts after authentication.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconnectSchedule {
    pub steps: Vec<Duration>,
    pub slow_after_failures: u32,
    pub slow_delay: Duration,
}

impl Default for ReconnectSchedule {
    fn default() -> Self {
        Self {
            steps: [500, 1000, 2000, 4000, 8000, 15000, 30000, 60000]
                .into_iter()
                .map(Duration::from_millis)
                .collect(),
            slow_after_failures: 12,
            slow_delay: Duration::from_secs(90),
        }
    }
}

impl ReconnectSchedule {
    /// The wait after the `failures`-th consecutive failed attempt (1-based).
    pub fn delay(&self, failures: u32) -> Duration {
        assert!(failures >= 1, "delay is asked after a failure");
        if failures > self.slow_after_failures {
            return self.slow_delay;
        }
        self.steps[(failures as usize).min(self.steps.len()) - 1]
    }
}

/// When to probe a quiet connection with `status.get {probe:true}` and when
/// to give up on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LivenessPolicy {
    /// Probe after this long without receiving anything.
    pub idle: Duration,
    pub probe_timeout: Duration,
    pub max_failures: u32,
    /// Back from the background or a network change: one short probe decides.
    pub urgent_probe_timeout: Duration,
    pub urgent_max_failures: u32,
}

impl Default for LivenessPolicy {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(20),
            probe_timeout: Duration::from_secs(8),
            max_failures: 3,
            urgent_probe_timeout: Duration::from_secs(4),
            urgent_max_failures: 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkTiming {
    /// TCP + WebSocket upgrade.
    pub connect_deadline: Duration,
    /// Socket open to `e2ee_authenticated`.
    pub handshake_deadline: Duration,
    /// Default per-request timeout.
    pub request_timeout: Duration,
    /// `runtime.clientCapabilities.update` right after connecting.
    pub capabilities_timeout: Duration,
    /// Consecutive rejections before giving up with `AuthFailed`.
    pub max_rejections: u32,
    pub liveness: LivenessPolicy,
    pub reconnect: ReconnectSchedule,
}

impl Default for LinkTiming {
    fn default() -> Self {
        Self {
            connect_deadline: Duration::from_secs(12),
            handshake_deadline: Duration::from_secs(10),
            request_timeout: Duration::from_secs(30),
            capabilities_timeout: Duration::from_secs(5),
            max_rejections: 3,
            liveness: LivenessPolicy::default(),
            reconnect: ReconnectSchedule::default(),
        }
    }
}

pub(crate) type ParamsFn = Arc<dyn Fn() -> Value + Send + Sync>;

#[derive(Default)]
struct Shared {
    loop_task: Option<JoinHandle<()>>,
    watchdog: Option<JoinHandle<()>>,
    handshaking: Option<Arc<dyn Socket>>,
    host_capabilities: HashSet<String>,
    last_connect_failure: Option<String>,
}

struct Inner {
    host: LinkHost,
    device_token: String,
    connector: Arc<dyn Connector>,
    timing: LinkTiming,
    limits: LinkLimits,
    runtime: tokio::runtime::Handle,
    state: watch::Sender<LinkState>,
    channel: watch::Sender<Option<Channel>>,
    retry: Arc<Notify>,
    shared: Mutex<Shared>,
}

/// A handle to the link; clones share it.
#[derive(Clone)]
pub struct Link {
    inner: Arc<Inner>,
}

enum Attempt {
    Authenticated(Channel),
    Rejected,
    Failed,
}

enum Negotiation {
    Accepted(HashSet<String>),
    Incompatible,
    Failed,
}

enum HandshakeFailure {
    Protocol,
    ClosedByHost,
    Socket,
}

impl Link {
    pub fn new(
        host: LinkHost,
        device_token: String,
        connector: Arc<dyn Connector>,
        timing: LinkTiming,
        limits: LinkLimits,
        runtime: tokio::runtime::Handle,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                host,
                device_token,
                connector,
                timing,
                limits,
                runtime,
                state: watch::channel(LinkState::Idle).0,
                channel: watch::channel(None).0,
                retry: Arc::new(Notify::new()),
                shared: Mutex::new(Shared::default()),
            }),
        }
    }

    pub fn host(&self) -> &LinkHost {
        &self.inner.host
    }

    pub fn device_token(&self) -> &str {
        &self.inner.device_token
    }

    pub fn timing(&self) -> &LinkTiming {
        &self.inner.timing
    }

    pub fn state(&self) -> LinkState {
        self.inner.state.borrow().clone()
    }

    /// The current state, then every change.
    pub fn states(&self) -> watch::Receiver<LinkState> {
        self.inner.state.subscribe()
    }

    /// Why the last attempt could not open the socket; cleared when one opens.
    pub fn last_connect_failure(&self) -> Option<String> {
        self.inner
            .shared
            .lock()
            .unwrap()
            .last_connect_failure
            .clone()
    }

    /// Starts connecting; reconnects on its own until `stop()` or a terminal state.
    pub fn start(&self) {
        let mut shared = self.inner.shared.lock().unwrap();
        if shared.loop_task.is_some() || self.state().is_terminal() {
            return;
        }
        let weak = Arc::downgrade(&self.inner);
        shared.loop_task = Some(self.inner.runtime.spawn(Inner::run(weak)));
    }

    /// Closes the connection and stops reconnecting. Pending calls fail with `Stopped`.
    pub fn stop(&self) {
        if self.state() == LinkState::Stopped {
            return;
        }
        if let Some(socket) = self.inner.shared.lock().unwrap().handshaking.take() {
            socket.close(close_code::NORMAL, "Client stopped");
        }
        self.inner.enter_terminal(LinkState::Stopped);
    }

    /// The app came back from the background or the network changed: probe
    /// the live connection with a short deadline, or retry at once if waiting.
    pub fn connection_may_have_changed(&self) {
        if matches!(self.state(), LinkState::Waiting { .. }) {
            self.inner.retry.notify_one();
            return;
        }
        let Some(channel) = self.inner.channel.borrow().clone() else {
            return;
        };
        let policy = self.inner.timing.liveness.clone();
        self.inner.runtime.spawn(async move {
            for _ in 0..policy.urgent_max_failures {
                if probe(&channel, policy.urgent_probe_timeout).await {
                    return;
                }
            }
            channel.close(close_code::NORMAL, "Liveness probe failed");
        });
    }

    /// Sends `method` with `params` and returns the result. Waits for a
    /// connection first; the timeout covers the wait and the call.
    pub async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, LinkError> {
        let (channel, remaining) = self.channel_within(timeout).await?;
        channel.request(method, &params, remaining).await
    }

    /// The capabilities the host advertised, once connected.
    pub async fn capabilities(
        &self,
        timeout: Option<Duration>,
    ) -> Result<HashSet<String>, LinkError> {
        self.channel_within(timeout).await?;
        Ok(self.inner.shared.lock().unwrap().host_capabilities.clone())
    }

    /// One router call. Link and RPC failures are errors; HTTP statuses are in the response.
    pub async fn send(
        &self,
        request: &RawRequest,
        timeout: Option<Duration>,
    ) -> Result<RawResponse, LinkError> {
        let (channel, remaining) = self.channel_within(timeout).await?;
        let reply = channel
            .call(
                method::REQUEST,
                &params_value(&request.params(None)),
                remaining,
            )
            .await?;
        RawResponse::from_reply(reply)
    }

    /// Uploads an image to an upload route with one multipart part named
    /// `image`; the bytes travel in binary frames, at most 20 MiB.
    pub async fn upload(
        &self,
        request: &RawRequest,
        file_name: &str,
        content_type: &str,
        data: &[u8],
        timeout: Option<Duration>,
    ) -> Result<RawResponse, LinkError> {
        let params = request.params(Some((file_name, content_type)));
        let (channel, remaining) = self.channel_within(timeout).await?;
        let reply = channel.upload(&params, data, remaining).await?;
        RawResponse::from_reply(reply)
    }

    /// Subscribes to a desktop stream (`/streams/...` path template) and keeps
    /// the subscription across reconnects and reader overflows; each starts it
    /// over with `Started` and a fresh snapshot. `params` is read again at
    /// every (re)subscription, so a reconnect follows the reader's current view.
    pub fn subscribe(
        &self,
        stream: &str,
        params: impl Fn() -> Value + Send + Sync + 'static,
    ) -> Subscription {
        let queue = EventQueue::new(
            self.inner.limits.subscription_events,
            self.inner.limits.subscription_bytes,
        );
        let subscription = Subscription::new(queue.clone());
        if let Some(error) = self.state().terminal_error() {
            queue.finish(Some(error));
            return subscription;
        }
        self.inner.runtime.spawn(run_subscription(
            Arc::downgrade(&self.inner),
            stream.to_owned(),
            Arc::new(params),
            queue,
        ));
        subscription
    }

    async fn channel_within(
        &self,
        timeout: Option<Duration>,
    ) -> Result<(Channel, Duration), LinkError> {
        let timeout = timeout.unwrap_or(self.inner.timing.request_timeout);
        let deadline = Instant::now() + timeout;
        let channel = tokio::time::timeout(timeout, self.inner.current_channel())
            .await
            .unwrap_or(Err(LinkError::Timeout))?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(LinkError::Timeout);
        }
        Ok((channel, remaining))
    }
}

impl Inner {
    fn set_state(&self, state: LinkState) {
        self.state.send_if_modified(|current| {
            if *current == state {
                return false;
            }
            *current = state;
            true
        });
    }

    /// The published channel, waiting for one; the terminal state's error if
    /// the link has stopped for good.
    async fn current_channel(&self) -> Result<Channel, LinkError> {
        let mut channels = self.channel.subscribe();
        let mut states = self.state.subscribe();
        loop {
            if let Some(channel) = channels.borrow_and_update().clone() {
                if channel.end().is_none() {
                    return Ok(channel);
                }
            }
            if let Some(error) = states.borrow_and_update().terminal_error() {
                return Err(error);
            }
            tokio::select! {
                _ = channels.changed() => {}
                _ = states.changed() => {}
            }
        }
    }

    async fn run(weak: Weak<Inner>) {
        let (mut failures, mut rejections, mut attempt) = (0u32, 0u32, 0u32);
        loop {
            let Some(this) = weak.upgrade() else { return };
            if this.state.borrow().is_terminal() {
                return;
            }
            attempt += 1;
            this.set_state(LinkState::Connecting { attempt });
            match this.connect_once().await {
                Attempt::Authenticated(channel) => {
                    failures = 0;
                    match this.negotiate(&channel).await {
                        Negotiation::Incompatible => {
                            channel.close(close_code::NORMAL, "Client closed");
                            this.enter_terminal(LinkState::Incompatible);
                            return;
                        }
                        Negotiation::Failed => {
                            // The host refuses `request` and `subscribe` until the update succeeds.
                            channel.close(close_code::NORMAL, "Client closed");
                            rejections = 0;
                        }
                        Negotiation::Accepted(capabilities) => {
                            if this.state.borrow().is_terminal() {
                                channel.close(close_code::NORMAL, "Client stopped");
                                return;
                            }
                            this.shared.lock().unwrap().host_capabilities = capabilities;
                            // A channel the host already closed during negotiation is never published.
                            if channel.end().is_none() {
                                this.publish(&channel);
                            }
                            drop(this);
                            let end = channel.ended().await;
                            let Some(this) = weak.upgrade() else { return };
                            this.unpublish(&channel);
                            rejections = if end == ChannelEnd::Rejected {
                                rejections + 1
                            } else {
                                0
                            };
                        }
                    }
                }
                Attempt::Rejected => rejections += 1,
                Attempt::Failed => {}
            }
            let Some(this) = weak.upgrade() else { return };
            if this.state.borrow().is_terminal() {
                return;
            }
            if rejections >= this.timing.max_rejections {
                this.enter_terminal(LinkState::AuthFailed);
                return;
            }
            failures += 1;
            let delay = this.timing.reconnect.delay(failures);
            this.set_state(LinkState::Waiting { failures, delay });
            let retry = this.retry.clone();
            drop(this);
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = retry.notified() => {}
            }
        }
    }

    /// One attempt: open the socket within the connect deadline, then
    /// authenticate within the handshake deadline.
    async fn connect_once(&self) -> Attempt {
        let deadline = self.timing.connect_deadline;
        let socket =
            match tokio::time::timeout(deadline, self.connector.connect(&self.host.endpoint)).await
            {
                Err(_) => {
                    self.shared.lock().unwrap().last_connect_failure =
                        Some(format!("No answer within {}s", deadline.as_secs()));
                    return Attempt::Failed;
                }
                Ok(Err(reason)) => {
                    self.shared.lock().unwrap().last_connect_failure = Some(reason);
                    return Attempt::Failed;
                }
                Ok(Ok(socket)) => socket,
            };
        {
            let mut shared = self.shared.lock().unwrap();
            shared.last_connect_failure = None;
            if self.state.borrow().is_terminal() {
                socket.close(close_code::NORMAL, "Client stopped");
                return Attempt::Failed;
            }
            shared.handshaking = Some(socket.clone());
        }
        let mut secret = [0u8; 32];
        let mut nonce = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut secret);
        rand::rngs::OsRng.fill_bytes(&mut nonce);
        let initiator = Initiator::new(
            self.host.context.clone(),
            self.host.public_key,
            self.device_token.clone(),
            secret,
            nonce,
        );
        let outcome = tokio::time::timeout(
            self.timing.handshake_deadline,
            handshake(socket.as_ref(), initiator),
        )
        .await;
        self.shared.lock().unwrap().handshaking = None;
        match outcome {
            Err(_) => {
                socket.close(close_code::HANDSHAKE_TIMEOUT, "E2EE handshake timeout");
                Attempt::Failed
            }
            Ok(Ok(framer)) => Attempt::Authenticated(Channel::spawn(
                socket,
                framer,
                self.device_token.clone(),
                self.limits.clone(),
            )),
            Ok(Err(HandshakeFailure::ClosedByHost)) => Attempt::Rejected,
            Ok(Err(HandshakeFailure::Protocol)) => {
                socket.close(close_code::INVALID_HANDSHAKE, "Invalid handshake message");
                Attempt::Rejected
            }
            Ok(Err(HandshakeFailure::Socket)) => {
                socket.close(close_code::NORMAL, "Handshake failed");
                Attempt::Failed
            }
        }
    }

    /// `runtime.clientCapabilities.update`; calls and subscriptions wait until
    /// it succeeds, since the connection is published only then.
    async fn negotiate(&self, channel: &Channel) -> Negotiation {
        let params = params_value(&CapabilitiesParams {
            client_capabilities: wire::CLIENT_CAPABILITIES
                .iter()
                .map(|c| c.to_string())
                .collect(),
            api_generation: wire::API_GENERATION,
        });
        match channel
            .request(
                method::CAPABILITIES_UPDATE,
                &params,
                self.timing.capabilities_timeout,
            )
            .await
        {
            Ok(result) => Negotiation::Accepted(
                result["capabilities"]
                    .as_array()
                    .map(|caps| {
                        caps.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default(),
            ),
            Err(LinkError::Rpc(error)) if error.is(ErrorCode::IncompatibleApi) => {
                Negotiation::Incompatible
            }
            Err(_) => Negotiation::Failed,
        }
    }

    fn publish(&self, channel: &Channel) {
        self.channel.send_replace(Some(channel.clone()));
        self.set_state(LinkState::Connected);
        let watchdog = self.runtime.spawn(watch_liveness(
            channel.clone(),
            self.timing.liveness.clone(),
        ));
        if let Some(old) = self.shared.lock().unwrap().watchdog.replace(watchdog) {
            old.abort();
        }
    }

    fn unpublish(&self, channel: &Channel) {
        let current = self.channel.send_if_modified(|current| {
            if current.as_ref().is_some_and(|c| c.same(channel)) {
                *current = None;
                true
            } else {
                false
            }
        });
        if current {
            if let Some(watchdog) = self.shared.lock().unwrap().watchdog.take() {
                watchdog.abort();
            }
        }
    }

    fn enter_terminal(&self, terminal: LinkState) {
        let (loop_task, watchdog) = {
            let mut shared = self.shared.lock().unwrap();
            (shared.loop_task.take(), shared.watchdog.take())
        };
        if let Some(task) = loop_task {
            task.abort();
        }
        if let Some(task) = watchdog {
            task.abort();
        }
        if let Some(channel) = self.channel.send_replace(None) {
            channel.close(close_code::NORMAL, "Client closed");
        }
        self.set_state(terminal);
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let shared = self.shared.get_mut().unwrap();
        for task in [shared.loop_task.take(), shared.watchdog.take()]
            .into_iter()
            .flatten()
        {
            task.abort();
        }
        if let Some(socket) = shared.handshaking.take() {
            socket.close(close_code::NORMAL, "Client stopped");
        }
        if let Some(channel) = self.channel.send_replace(None) {
            channel.close(close_code::NORMAL, "Client closed");
        }
    }
}

async fn handshake(
    socket: &dyn Socket,
    mut initiator: Initiator,
) -> Result<Framer, HandshakeFailure> {
    async fn receive_text(socket: &dyn Socket) -> Result<String, HandshakeFailure> {
        match socket.receive().await {
            Ok(Message::Text(text)) => Ok(text),
            Ok(Message::Binary(_)) => Err(HandshakeFailure::Protocol),
            // An application close code from the host is its verdict on the handshake.
            Err(SocketClosed {
                code: 4000..=4999,
                remote: true,
                ..
            }) => Err(HandshakeFailure::ClosedByHost),
            Err(_) => Err(HandshakeFailure::Socket),
        }
    }
    let protocol = |_: HandshakeError| HandshakeFailure::Protocol;
    socket
        .send(Message::Text(initiator.hello()))
        .await
        .map_err(|_| HandshakeFailure::Socket)?;
    let auth = initiator
        .receive_ready(&receive_text(socket).await?)
        .map_err(protocol)?;
    socket
        .send(Message::Text(auth))
        .await
        .map_err(|_| HandshakeFailure::Socket)?;
    initiator
        .receive_authenticated(&receive_text(socket).await?)
        .map_err(protocol)
}

/// True when the host answered, even with an error.
async fn probe(channel: &Channel, timeout: Duration) -> bool {
    matches!(
        channel
            .request(method::STATUS, &json!({"probe": true}), timeout)
            .await,
        Ok(_) | Err(LinkError::Rpc(_))
    )
}

/// Probes after `idle` silence and closes the channel after `max_failures`
/// unanswered probes in a row. A probe that times out leaves the link still
/// silent, so the next probe follows at once.
async fn watch_liveness(channel: Channel, policy: LivenessPolicy) {
    let mut failures = 0;
    while channel.end().is_none() {
        let silence = channel.last_received().elapsed();
        if silence < policy.idle {
            tokio::time::sleep(policy.idle - silence).await;
            continue;
        }
        if probe(&channel, policy.probe_timeout).await {
            failures = 0;
        } else {
            failures += 1;
            if failures >= policy.max_failures {
                channel.close(close_code::NORMAL, "Liveness probe failed");
                return;
            }
        }
    }
}

enum Pass {
    /// Subscribe again on the same or the next connection.
    Restart,
    /// The connection ended; wait for the next one.
    Reconnect,
    Done,
}

/// Keeps one subscription alive: subscribes on every published connection,
/// forwards events to the reader's queue, starts over when the reader falls
/// behind and releases the host's side when the reader leaves.
async fn run_subscription(
    link: Weak<Inner>,
    stream: String,
    params: ParamsFn,
    queue: Arc<EventQueue>,
) {
    let stream_message_bytes = match link.upgrade() {
        Some(inner) => inner.limits.stream_message_bytes,
        None => return,
    };
    loop {
        let Some(inner) = link.upgrade() else { return };
        let channel = tokio::select! {
            channel = inner.current_channel() => channel,
            _ = queue.reader_gone() => return,
        };
        drop(inner);
        let channel = match channel {
            Ok(channel) => channel,
            Err(error) => {
                queue.finish(Some(error));
                return;
            }
        };
        let pass = subscribe_once(&channel, &stream, &params, &queue, stream_message_bytes).await;
        match pass {
            Pass::Done => return,
            Pass::Restart => continue,
            Pass::Reconnect => {
                let ended = channel.ended();
                tokio::select! {
                    _ = ended => {}
                    _ = queue.reader_gone() => return,
                }
            }
        }
    }
}

async fn subscribe_once(
    channel: &Channel,
    stream: &str,
    params: &ParamsFn,
    queue: &EventQueue,
    stream_message_bytes: usize,
) -> Pass {
    let request = SubscribeParams {
        stream: stream.to_owned(),
        params: match params() {
            Value::Object(params) => params,
            _ => Default::default(),
        },
    };
    let mut responses = match channel.open_stream(method::SUBSCRIBE, &params_value(&request)) {
        Ok(responses) => responses,
        Err(_) => return Pass::Reconnect,
    };
    let mut subscription_id: Option<String> = None;
    let mut assembling: Option<String> = None;
    // The reader left before `ready`: keep reading to learn the host's id, then release it.
    let mut abandoned = false;
    loop {
        let next = if abandoned {
            responses.next().await
        } else {
            tokio::select! {
                next = responses.next() => next,
                _ = queue.reader_gone() => {
                    match &subscription_id {
                        Some(id) => {
                            release(channel, id);
                            return Pass::Done;
                        }
                        None => {
                            abandoned = true;
                            continue;
                        }
                    }
                }
            }
        };
        let result = match next {
            Ok(Some(result)) => result,
            Ok(None) => {
                queue.finish(None);
                return Pass::Done;
            }
            Err(StreamError::Link(LinkError::Disconnected)) => return Pass::Reconnect,
            Err(StreamError::Overflow) => {
                if let Some(id) = &subscription_id {
                    release(channel, id);
                }
                return Pass::Restart;
            }
            Err(StreamError::Link(error)) => {
                queue.finish(Some(error));
                return Pass::Done;
            }
        };
        let parsed = match SubscriptionEvent::parse(result) {
            Ok(parsed) => parsed,
            Err(error) => {
                queue.finish(Some(malformed(error)));
                return Pass::Done;
            }
        };
        if abandoned {
            if let SubscriptionEvent::Ready { subscription_id } = parsed {
                release(channel, &subscription_id);
            }
            return Pass::Done;
        }
        let wrong_id =
            |id: &str| LinkError::MalformedResponse(format!("message for subscription {id}"));
        let event = match parsed {
            SubscriptionEvent::Ready {
                subscription_id: id,
            } => {
                subscription_id = Some(id);
                assembling = None;
                StreamEvent::Started
            }
            SubscriptionEvent::Message {
                subscription_id: id,
                data,
            } => {
                if subscription_id.as_deref() != Some(id.as_str()) {
                    queue.finish(Some(wrong_id(&id)));
                    return Pass::Done;
                }
                StreamEvent::Message(data)
            }
            SubscriptionEvent::Part {
                subscription_id: id,
                text,
                last,
            } => {
                if subscription_id.as_deref() != Some(id.as_str()) {
                    queue.finish(Some(wrong_id(&id)));
                    return Pass::Done;
                }
                let mut joined = assembling.take().unwrap_or_default();
                joined.push_str(&text);
                if joined.len() > stream_message_bytes {
                    queue.finish(Some(LinkError::MalformedResponse(format!(
                        "stream message over {stream_message_bytes} bytes"
                    ))));
                    return Pass::Done;
                }
                if !last {
                    assembling = Some(joined);
                    continue;
                }
                match serde_json::from_str(&joined) {
                    Ok(message) => StreamEvent::Message(message),
                    Err(_) => {
                        queue.finish(Some(LinkError::MalformedResponse(
                            "joined stream message".into(),
                        )));
                        return Pass::Done;
                    }
                }
            }
            SubscriptionEvent::End { error, .. } => {
                if let Some(error) = &error {
                    tracing::warn!(stream, code = %error.code, message = %error.message, "subscription ended");
                }
                queue.finish(error.map(LinkError::Rpc));
                return Pass::Done;
            }
        };
        match queue.push(event) {
            Pushed::Delivered => {}
            Pushed::Overflowed => {
                tracing::info!(
                    stream,
                    "subscription overflowed its reader; subscribing again"
                );
                if let Some(id) = &subscription_id {
                    release(channel, id);
                }
                return Pass::Restart;
            }
            Pushed::Closed => {
                if let Some(id) = &subscription_id {
                    release(channel, id);
                }
                return Pass::Done;
            }
        }
    }
}

fn release(channel: &Channel, subscription_id: &str) {
    let channel = channel.clone();
    let params = params_value(&UnsubscribeParams {
        subscription_id: subscription_id.to_owned(),
    });
    tokio::spawn(async move {
        let _ = channel
            .request(method::UNSUBSCRIBE, &params, Duration::from_secs(30))
            .await;
    });
}

/// Typed RPC params as the JSON value an envelope carries.
fn params_value(params: &impl serde::Serialize) -> Value {
    serde_json::to_value(params).expect("params always serialize")
}
