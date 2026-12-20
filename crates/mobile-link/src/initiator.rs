//! The phone's side of the E2EE handshake as a pure state machine, in
//! version 4: the caller sends `hello()`, feeds the host's plaintext
//! `e2ee_ready` to `receive_ready` and sends the sealed `e2ee_auth` it
//! returns, then feeds the host's sealed answer to `receive_authenticated`,
//! which yields the session's `Framer`. The QR's host key is the only trust
//! anchor; the session keys also depend on the host's key for this
//! connection, so a host key that leaks later opens no recorded session.
use crate::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::Value;

/// Why a handshake did not authenticate. Every case counts as a rejection.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HandshakeError {
    /// `e2ee_ready` broke the contract (keys, values, encodings, echo, context).
    #[error("invalid e2ee_ready: {0}")]
    InvalidReady(&'static str),
    /// `e2ee_ready` carried another key than the one the QR pinned.
    #[error("the desktop's key is not the paired one")]
    HostKeyMismatch,
    /// The host answered `e2ee_error` with this code.
    #[error("the desktop refused the connection: {0}")]
    Rejected(String),
    /// The sealed answer to `e2ee_auth` did not open or did not bind this transcript.
    #[error("invalid e2ee_authenticated: {0}")]
    InvalidAuthenticated(&'static str),
}

/// The handshake version the phone speaks.
const VERSION: Version = Version::V4;

pub struct Initiator {
    context: Context,
    pinned_host_key: [u8; 32],
    device_token: String,
    client: HostKey,
    client_nonce: [u8; 32],
    session: Option<(Framer, [u8; 32])>,
}

impl Initiator {
    /// `client_secret` and `client_nonce` must be fresh random bytes per connection.
    pub fn new(
        context: Context,
        pinned_host_key: [u8; 32],
        device_token: String,
        client_secret: [u8; 32],
        client_nonce: [u8; 32],
    ) -> Self {
        Self {
            context,
            pinned_host_key,
            device_token,
            client: HostKey::from_secret(client_secret),
            client_nonce,
            session: None,
        }
    }

    /// `e2ee_hello` in the key order of the protocol.
    pub fn hello(&self) -> String {
        format!(
            r#"{{"type":"e2ee_hello","v":{},"clientPublicKeyB64":{},"clientNonceB64":{},"capabilities":{{"framing":[2],"payloadKinds":["text","binary"]}},"context":{}}}"#,
            VERSION.number(),
            quote(&STANDARD.encode(self.client.public_key())),
            quote(&STANDARD.encode(self.client_nonce)),
            context_json(&self.context),
        )
    }

    /// Validates `e2ee_ready`, derives the session keys and returns the sealed
    /// `e2ee_auth` frame (counter 0), base64 for a WebSocket text message.
    pub fn receive_ready(&mut self, text: &str) -> std::result::Result<String, HandshakeError> {
        use HandshakeError::InvalidReady;
        let v = strict_json(text).map_err(|_| InvalidReady("not JSON"))?;
        if v["type"] == "e2ee_error" {
            return Err(HandshakeError::Rejected(error_code(&v)));
        }
        exact(&v, &ready_keys(VERSION)).map_err(|_| InvalidReady("keys"))?;
        if v["type"] != "e2ee_ready" {
            return Err(InvalidReady("type"));
        }
        version_is(&v, VERSION).map_err(|_| InvalidReady("v"))?;
        capabilities(&v["selection"], true).map_err(|_| InvalidReady("selection"))?;
        let expected_context =
            serde_json::to_value(&self.context).map_err(|_| InvalidReady("context"))?;
        if v["context"] != expected_context {
            return Err(InvalidReady("context"));
        }
        let field = |key: &'static str| {
            text_field(&v, key)
                .and_then(b32)
                .map_err(|_| InvalidReady(key))
        };
        let desktop_key = field("desktopPublicKeyB64")?;
        let desktop_ephemeral = field("desktopEphemeralKeyB64")?;
        let echo = field("clientNonceB64")?;
        let desktop_nonce = field("desktopNonceB64")?;
        if !eq(&echo, &self.client_nonce) {
            return Err(InvalidReady("clientNonceB64 echo"));
        }
        if !eq(&desktop_key, &self.pinned_host_key) {
            return Err(HandshakeError::HostKeyMismatch);
        }
        let static_shared = self
            .client
            .shared(VERSION, desktop_key)
            .map_err(|_| InvalidReady("desktop key"))?;
        let ephemeral_shared = self
            .client
            .shared(VERSION, desktop_ephemeral)
            .map_err(|_| InvalidReady("desktop ephemeral key"))?;
        let client_key = self.client.public_key();
        let tr = transcript(
            VERSION,
            &self.context,
            &client_key,
            &self.client_nonce,
            &desktop_key,
            Some(&desktop_ephemeral),
            &desktop_nonce,
        );
        let keys = SessionKeys::derive(
            VERSION,
            &[static_shared, ephemeral_shared].concat(),
            &self.client_nonce,
            &desktop_nonce,
            &tr,
        );
        let hash = keys.transcript_hash;
        let mut framer = Framer::initiator(keys);
        let auth = format!(
            r#"{{"type":"e2ee_auth","v":{},"transcriptHashB64":{},"deviceToken":{}}}"#,
            VERSION.number(),
            quote(&STANDARD.encode(hash)),
            quote(&self.device_token),
        );
        let frame = framer
            .seal(Kind::Text, auth.as_bytes())
            .map_err(|_| InvalidReady("seal"))?;
        self.session = Some((framer, hash));
        Ok(STANDARD.encode(frame))
    }

    /// Opens the host's sealed answer to `e2ee_auth` and checks that it binds
    /// this transcript; the returned framer carries the session from here on.
    pub fn receive_authenticated(self, text: &str) -> std::result::Result<Framer, HandshakeError> {
        use HandshakeError::InvalidAuthenticated;
        let (mut framer, hash) = self
            .session
            .ok_or(InvalidAuthenticated("ready not received"))?;
        let payload = b64(text)
            .and_then(|frame| framer.open(Kind::Text, &frame))
            .map_err(|_| InvalidAuthenticated("frame does not open"))?;
        let v = std::str::from_utf8(&payload)
            .ok()
            .and_then(|s| strict_json(s).ok())
            .ok_or(InvalidAuthenticated("not JSON"))?;
        if v["type"] == "e2ee_error" {
            return Err(HandshakeError::Rejected(error_code(&v)));
        }
        let bound = exact(&v, &["type", "v", "transcriptHashB64"]).is_ok()
            && v["type"] == "e2ee_authenticated"
            && version_is(&v, VERSION).is_ok()
            && text_field(&v, "transcriptHashB64")
                .and_then(b32)
                .is_ok_and(|h| eq(&h, &hash));
        if !bound {
            return Err(InvalidAuthenticated(
                "not e2ee_authenticated for this transcript",
            ));
        }
        Ok(framer)
    }
}

fn text_field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    crate::handshake::text(v, key)
}

fn error_code(v: &Value) -> String {
    v["error"]["code"].as_str().unwrap_or("unknown").to_owned()
}

/// A JSON string literal.
pub(crate) fn quote(s: &str) -> String {
    serde_json::to_string(s).expect("strings always serialize")
}

/// The context object in the key order of the protocol.
fn context_json(c: &Context) -> String {
    let mut out = format!(
        r#"{{"protocol":{},"initiator":"mobile","responder":"desktop","transport":{}"#,
        quote(PROTOCOL),
        quote(c.transport()),
    );
    if let Some(id) = c.relay_host_id() {
        out.push_str(&format!(r#","relayHostId":{}"#, quote(id)));
    }
    out.push('}');
    out
}
