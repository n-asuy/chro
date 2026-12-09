//! A fake desktop for tests of the phone (feature `testing`): in-memory
//! sockets driven by the real `Responder` and registry, with a scripted RPC
//! handler. Everything runs on the caller's tokio runtime, so tests may pause
//! time and let deadlines and the reconnect schedule run instantly.
use super::*;
use crate::{
    Action, Context, Endpoint, HostKey, Kind, Offer, Offers, Registry, Responder, WireMessage,
};
use futures::future::BoxFuture;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

/// One RPC the desk received. An upload's params also carry
/// `uploadedBytes` and `uploadedSum` of the body it reassembled.
#[derive(Clone, Debug)]
pub struct Received {
    pub id: String,
    pub method: String,
    pub params: Value,
}

/// What the desk answers to one RPC.
pub enum Answer {
    /// A text frame with this envelope.
    Envelope(Value),
    /// Binary frames (plaintexts in the binary frame layout).
    Binary(Vec<Vec<u8>>),
    /// Nothing.
    Silence,
}

pub fn ok(id: &str, result: Value) -> Answer {
    Answer::Envelope(json!({"id": id, "ok": true, "result": result, "_meta": {}}))
}

pub fn err(id: &str, code: &str, message: &str) -> Answer {
    Answer::Envelope(json!({"id": id, "ok": false, "error": {"code": code, "message": message}}))
}

/// A `streaming:true` response envelope.
pub fn streaming(id: &str, result: Value) -> Value {
    json!({"id": id, "ok": true, "streaming": true, "result": result})
}

/// The binary frames of a reply body, as the host splits it.
pub fn binary_reply(id: &str, status: u16, content_type: &str, body: &[u8]) -> Answer {
    let chunks: Vec<&[u8]> = if body.is_empty() {
        vec![&[]]
    } else {
        body.chunks(768 * 1024).collect()
    };
    let count = chunks.len();
    let frames = chunks
        .into_iter()
        .enumerate()
        .map(|(seq, chunk)| {
            let mut header = Map::new();
            header.insert("id".into(), json!(id));
            header.insert("seq".into(), json!(seq));
            header.insert("final".into(), json!(seq == count - 1));
            if seq == 0 {
                header.insert("ok".into(), json!(true));
                header.insert(
                    "result".into(),
                    json!({"status": status, "contentType": content_type, "contentLength": body.len()}),
                );
            }
            super::wire::binary::encode(&header, chunk)
        })
        .collect();
    Answer::Binary(frames)
}

/// The id the default handler gives the subscription of request `id`.
pub fn subscription_id(request_id: &str) -> String {
    format!("sub-{request_id}")
}

/// The default desk: capabilities accepted, `status.get` answered with the
/// ticket-exchange capability, router calls forbidden, subscriptions ready.
/// `pairing.exchangeTicket` is always served by the registry itself.
pub fn default_answer(request: &Received) -> Vec<Answer> {
    match request.method.as_str() {
        "runtime.clientCapabilities.update" => vec![ok(
            &request.id,
            json!({"capabilities": [MESSAGE_PARTS_CAPABILITY], "apiGeneration": API_GENERATION}),
        )],
        "status.get" => vec![ok(
            &request.id,
            json!({
                "apiGeneration": API_GENERATION,
                "capabilities": ["pairing.ticket-exchange.v1"],
                "machineName": "Desk",
                "version": "0.1.0",
            }),
        )],
        "subscribe" => vec![Answer::Envelope(streaming(
            &request.id,
            json!({"type": "ready", "subscriptionId": subscription_id(&request.id)}),
        ))],
        "subscribe.unsubscribe" => vec![ok(&request.id, json!({}))],
        _ => vec![err(
            &request.id,
            "forbidden",
            "this endpoint is not available to paired devices",
        )],
    }
}

/// Something the test sends on the newest connection.
pub enum Push {
    /// A sealed text frame with this JSON.
    Text(Value),
    /// The desk closes the socket with this code.
    Close(u16),
}

type Handler = Box<dyn Fn(&Received) -> Vec<Answer> + Send + Sync>;

struct DeskState {
    host: HostKey,
    registry: Mutex<Registry>,
    registry_path: std::path::PathBuf,
    offer: Offer,
    handler: Mutex<Handler>,
    received: Mutex<Vec<Received>>,
    connections: Mutex<Vec<mpsc::UnboundedSender<Push>>>,
    connects: AtomicUsize,
    refuse: AtomicUsize,
    hang: AtomicUsize,
    lose_exchange_answers: AtomicUsize,
    revoke_on_exchange: std::sync::atomic::AtomicBool,
}

impl Drop for DeskState {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.registry_path);
    }
}

/// A desktop with one issued offer. Clones share it; it is also the
/// `Connector` its links dial.
#[derive(Clone)]
pub struct FakeDesk(Arc<DeskState>);

impl Default for FakeDesk {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeDesk {
    pub fn new() -> Self {
        let registry_path =
            std::env::temp_dir().join(format!("chro-fake-desk-{}", rand::random::<u64>()));
        let mut registry = Registry::open(&registry_path).expect("a fresh registry opens");
        let host = HostKey::generate();
        let issued = Offers::default()
            .issue(
                &mut registry,
                &host,
                "ws://desk:6768",
                "Phone",
                now_ms(),
                false,
            )
            .expect("the desk issues an offer");
        let offer = Offer::decode(&issued.pairing_url, crate::CodeSource::Camera)
            .expect("the desk's own offer decodes");
        Self(Arc::new(DeskState {
            host,
            registry: Mutex::new(registry),
            registry_path,
            offer,
            handler: Mutex::new(Box::new(default_answer)),
            received: Mutex::new(Vec::new()),
            connections: Mutex::new(Vec::new()),
            connects: AtomicUsize::new(0),
            refuse: AtomicUsize::new(0),
            hang: AtomicUsize::new(0),
            lose_exchange_answers: AtomicUsize::new(0),
            revoke_on_exchange: std::sync::atomic::AtomicBool::new(false),
        }))
    }

    /// The offer the desk's QR shows (its ticket is the offer's token).
    pub fn offer(&self) -> &Offer {
        &self.0.offer
    }

    pub fn pairing_url(&self) -> String {
        self.0.offer.pairing_url()
    }

    pub fn public_key(&self) -> [u8; 32] {
        self.0.host.public_key()
    }

    pub fn device_id(&self) -> String {
        self.0
            .offer
            .paired_device_id
            .clone()
            .expect("issued offers name the device")
    }

    /// Replaces the RPC handler (`pairing.exchangeTicket` stays the registry's).
    pub fn answer(&self, handler: impl Fn(&Received) -> Vec<Answer> + Send + Sync + 'static) {
        *self.0.handler.lock().unwrap() = Box::new(handler);
    }

    pub fn received(&self, method: &str) -> Vec<Received> {
        self.0
            .received
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.method == method)
            .cloned()
            .collect()
    }

    /// Sends on the newest connection.
    pub fn push(&self, push: Push) {
        if let Some(connection) = self.0.connections.lock().unwrap().last() {
            let _ = connection.send(push);
        }
    }

    /// Connection attempts so far, refused ones included.
    pub fn connects(&self) -> usize {
        self.0.connects.load(Ordering::SeqCst)
    }

    /// Refuses the next `n` connection attempts.
    pub fn refuse_next(&self, n: usize) {
        self.0.refuse.store(n, Ordering::SeqCst);
    }

    /// Leaves the next `n` connection attempts unanswered (no socket ever opens).
    pub fn hang_next(&self, n: usize) {
        self.0.hang.store(n, Ordering::SeqCst);
    }

    /// Commits the next `n` ticket exchanges but drops their answers, as when
    /// the reply is lost on the way.
    pub fn lose_exchange_answers(&self, n: usize) {
        self.0.lose_exchange_answers.store(n, Ordering::SeqCst);
    }

    /// Revokes the device right after it exchanges its ticket.
    pub fn revoke_on_exchange(&self) {
        self.0.revoke_on_exchange.store(true, Ordering::SeqCst);
    }

    /// Revokes the offer's device, as the desktop's Settings does.
    pub fn revoke(&self) {
        let id = self.device_id();
        self.0
            .registry
            .lock()
            .unwrap()
            .revoke(&id)
            .expect("the registry writes");
    }

    /// A link to this desk with `token`.
    pub fn link(&self, token: &str) -> Link {
        self.link_with(token, LinkTiming::default(), LinkLimits::default())
    }

    pub fn link_with(&self, token: &str, timing: LinkTiming, limits: LinkLimits) -> Link {
        Link::new(
            LinkHost::direct(self.0.offer.endpoint.clone(), self.public_key()),
            token.to_owned(),
            Arc::new(self.clone()),
            timing,
            limits,
            tokio::runtime::Handle::current(),
        )
    }

    async fn serve(self, socket: Arc<MemorySocket>) {
        let mut responder = Responder::new(self.0.host.clone(), Context::direct(), now_ms());
        let (push_tx, mut pushes) = mpsc::unbounded_channel();
        self.0.connections.lock().unwrap().push(push_tx);
        let mut upload: Option<(Map<String, Value>, Vec<u8>)> = None;
        loop {
            let incoming = tokio::select! {
                received = socket.receive() => received,
                Some(push) = pushes.recv() => {
                    match push {
                        Push::Text(v) => {
                            if let Ok(message) = responder.send(Kind::Text, v.to_string().as_bytes()) {
                                let _ = socket.send(wire(message)).await;
                            }
                        }
                        Push::Close(code) => {
                            socket.close(code, "Desk closed");
                            return;
                        }
                    }
                    continue;
                }
            };
            let Ok(message) = incoming else { return };
            let message = match message {
                Message::Text(t) => WireMessage::Text(t),
                Message::Binary(b) => WireMessage::Binary(b),
            };
            let actions = {
                let mut registry = self.0.registry.lock().unwrap();
                responder.receive(message, now_ms(), &mut registry)
            };
            for action in actions {
                match action {
                    Action::Send(message) => {
                        let _ = socket.send(wire(message)).await;
                    }
                    Action::Close(close) => {
                        socket.close(close.code, close.reason);
                        return;
                    }
                    Action::Payload {
                        kind: Kind::Text,
                        bytes,
                    } => {
                        let Ok(v) = serde_json::from_slice::<Value>(&bytes) else {
                            continue;
                        };
                        let request = Received {
                            id: v["id"].as_str().unwrap_or_default().to_owned(),
                            method: v["method"].as_str().unwrap_or_default().to_owned(),
                            params: v["params"].clone(),
                        };
                        self.answer_request(&mut responder, &socket, request).await;
                    }
                    Action::Payload {
                        kind: Kind::Binary,
                        bytes,
                    } => {
                        let Ok((header, chunk)) = super::wire::binary::decode(&bytes) else {
                            continue;
                        };
                        let (first, mut body) = upload
                            .take()
                            .unwrap_or_else(|| (header.clone(), Vec::new()));
                        body.extend_from_slice(chunk);
                        if header.get("final") != Some(&json!(true)) {
                            upload = Some((first, body));
                            continue;
                        }
                        let mut params = first["params"].clone();
                        params["uploadedBytes"] = json!(body.len());
                        params["uploadedSum"] = json!(body.iter().map(|b| *b as u64).sum::<u64>());
                        let request = Received {
                            id: first["id"].as_str().unwrap_or_default().to_owned(),
                            method: first["method"].as_str().unwrap_or_default().to_owned(),
                            params,
                        };
                        self.answer_request(&mut responder, &socket, request).await;
                    }
                }
            }
        }
    }

    async fn answer_request(
        &self,
        responder: &mut Responder,
        socket: &MemorySocket,
        request: Received,
    ) {
        self.0.received.lock().unwrap().push(request.clone());
        let answers = if request.method == "pairing.exchangeTicket" {
            let answer = self.exchange_ticket(responder, &request);
            if self.0.revoke_on_exchange.load(Ordering::SeqCst) {
                self.revoke();
            }
            let lost = self
                .0
                .lose_exchange_answers
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok();
            if lost {
                vec![]
            } else {
                vec![answer]
            }
        } else {
            (self.0.handler.lock().unwrap())(&request)
        };
        for answer in answers {
            let messages: Vec<WireMessage> = match answer {
                Answer::Envelope(v) => responder
                    .send(Kind::Text, v.to_string().as_bytes())
                    .into_iter()
                    .collect(),
                Answer::Binary(frames) => frames
                    .iter()
                    .filter_map(|f| responder.send(Kind::Binary, f).ok())
                    .collect(),
                Answer::Silence => vec![],
            };
            for message in messages {
                let _ = socket.send(wire(message)).await;
            }
        }
    }

    fn exchange_ticket(&self, responder: &Responder, request: &Received) -> Answer {
        let Some(credential) = responder.credential() else {
            return err(&request.id, "unauthorized", "not authenticated");
        };
        let Some(token) = request.params["deviceToken"].as_str() else {
            return err(&request.id, "invalid_request", "deviceToken");
        };
        let result = self
            .0
            .registry
            .lock()
            .unwrap()
            .exchange_ticket(credential, token, now_ms());
        match result {
            Ok(device_id) => ok(&request.id, json!({"deviceId": device_id})),
            Err(crate::Error::Protocol(code)) => err(&request.id, code, code),
            Err(e) => err(&request.id, "registry_unavailable", &e.to_string()),
        }
    }
}

impl Connector for FakeDesk {
    fn connect(&self, _endpoint: &Endpoint) -> BoxFuture<'static, Result<Arc<dyn Socket>, String>> {
        let desk = self.clone();
        Box::pin(async move {
            desk.0.connects.fetch_add(1, Ordering::SeqCst);
            if desk
                .0
                .hang
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
            {
                return futures::future::pending().await;
            }
            if desk
                .0
                .refuse
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
            {
                return Err("Connection refused".to_owned());
            }
            let (phone, server) = MemorySocket::pair();
            tokio::spawn(desk.serve(server));
            Ok(phone as Arc<dyn Socket>)
        })
    }
}

fn wire(message: WireMessage) -> Message {
    match message {
        WireMessage::Text(t) => Message::Text(t),
        WireMessage::Binary(b) => Message::Binary(b),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
