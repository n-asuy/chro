//! The plaintext inside encrypted frames, as both ends of the link read and
//! write it: the desktop's device dispatcher and the phone's link.
//!
//! Text frames carry one RPC envelope each:
//!
//! - request `{id, deviceToken, method, params}`
//! - reply `{id, ok: true, result, _meta}` or
//!   `{id, ok: false, error: {code, message, data}, _meta}`, with
//!   `streaming: true` on every reply of a subscription, whose results are
//!   [`SubscriptionEvent`]s.
//!
//! Binary frames carry image uploads and file or image downloads in the
//! [`binary`] layout. `testdata/wire-vectors.json`, written from the protocol
//! description by `testdata/gen_wire_vectors.py`, pins every shape here byte
//! for byte.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The device API generation. Raised only when a listed endpoint changes
/// incompatibly; adding endpoints keeps it. The desktop's schema lock
/// records it and refuses an incompatible change that does not raise it.
pub const API_GENERATION: u64 = 1;
/// The host exchanges the QR ticket for a device-chosen token.
pub const TICKET_EXCHANGE_CAPABILITY: &str = "pairing.ticket-exchange.v1";
/// A device that declares this takes a stream message too large for one
/// reply as ordered [`SubscriptionEvent::Part`]s whose texts join to it.
pub const MESSAGE_PARTS_CAPABILITY: &str = "stream.message-parts.v1";
/// The host serves `/streams/session-list` and `GET /rpc/session-list`.
/// Phones without it read `/streams/tasks`.
pub const SESSION_LIST_CAPABILITY: &str = "sessions.list-window.v1";
/// What the host advertises in `status.get` and in the answer to
/// [`method::CAPABILITIES_UPDATE`].
pub const HOST_CAPABILITIES: &[&str] = &[
    TICKET_EXCHANGE_CAPABILITY,
    MESSAGE_PARTS_CAPABILITY,
    SESSION_LIST_CAPABILITY,
];
/// What the phone declares to the host.
pub const CLIENT_CAPABILITIES: &[&str] = &[MESSAGE_PARTS_CAPABILITY];
/// Largest JSON reply, before encryption and base64.
pub const MAX_JSON_REPLY_BYTES: usize = 4 * 1024 * 1024;
/// Largest binary reply, across all its chunks.
pub const MAX_BINARY_REPLY_BYTES: usize = 8 * 1024 * 1024;

/// The RPC methods of the device dispatcher.
pub mod method {
    /// Declares the device's API generation and capabilities; required
    /// before `request` and `subscribe`.
    pub const CAPABILITIES_UPDATE: &str = "runtime.clientCapabilities.update";
    /// Liveness and who answers.
    pub const STATUS: &str = "status.get";
    /// Swaps the QR ticket for a device-chosen token.
    pub const EXCHANGE_TICKET: &str = "pairing.exchangeTicket";
    /// One allowlisted router call.
    pub const REQUEST: &str = "request";
    /// A stream source, as repeated streaming replies.
    pub const SUBSCRIBE: &str = "subscribe";
    pub const UNSUBSCRIBE: &str = "subscribe.unsubscribe";
}

/// A frame that does not follow this layout.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct WireError(pub String);

fn invalid(message: impl Into<String>) -> WireError {
    WireError(message.into())
}

/// One request from a device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    pub id: String,
    pub device_token: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl Request {
    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("requests always serialize")
    }
}

/// Error codes of the dispatcher. Ticket exchange refusals pass the
/// registry's own codes through, so a reply's code is a string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    /// The frame is not a request envelope.
    BadRequest,
    /// The envelope's device token is not the connection's.
    Unauthorized,
    MethodNotFound,
    InvalidArgument,
    /// The endpoint is not on the device allowlist, or the device was not
    /// granted the scope it needs.
    Forbidden,
    /// No such route or stream.
    NotFound,
    /// The device speaks another API generation, or has not declared one.
    IncompatibleApi,
    ReplyTooLarge,
    /// Too many requests, subscriptions or uploads in flight, on this
    /// connection or on the server.
    RuntimeBusy,
    /// A request did not answer within the request deadline.
    DeadlineExceeded,
    Internal,
}

impl ErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            ErrorCode::BadRequest => "bad_request",
            ErrorCode::Unauthorized => "unauthorized",
            ErrorCode::MethodNotFound => "method_not_found",
            ErrorCode::InvalidArgument => "invalid_argument",
            ErrorCode::Forbidden => "forbidden",
            ErrorCode::NotFound => "not_found",
            ErrorCode::IncompatibleApi => "incompatible_api",
            ErrorCode::ReplyTooLarge => "reply_too_large",
            ErrorCode::RuntimeBusy => "runtime_busy",
            ErrorCode::DeadlineExceeded => "deadline_exceeded",
            ErrorCode::Internal => "internal",
        }
    }
}

/// An error reply's body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyError {
    pub code: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub data: Value,
}

impl ReplyError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::coded(code.as_str(), message)
    }

    pub fn coded(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
            data: Value::Null,
        }
    }

    pub fn is(&self, code: ErrorCode) -> bool {
        self.code == code.as_str()
    }
}

/// Who answered: the host runtime's identity.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyMeta {
    pub runtime_id: Option<String>,
}

/// One reply to a device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ReplyError>,
    #[serde(rename = "_meta", default)]
    pub meta: ReplyMeta,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub streaming: bool,
}

/// The id replies use when the request could not be parsed far enough to
/// have one.
pub const UNKNOWN_ID: &str = "unknown";

impl Reply {
    pub fn success(id: impl Into<String>, result: Value, meta: ReplyMeta) -> Self {
        Self {
            id: id.into(),
            ok: true,
            result: Some(result),
            error: None,
            meta,
            streaming: false,
        }
    }

    pub fn streamed(id: impl Into<String>, event: &SubscriptionEvent, meta: ReplyMeta) -> Self {
        Self {
            streaming: true,
            ..Self::success(
                id,
                serde_json::to_value(event).expect("events always serialize"),
                meta,
            )
        }
    }

    pub fn failure(id: impl Into<String>, error: ReplyError, meta: ReplyMeta) -> Self {
        Self {
            id: id.into(),
            ok: false,
            result: None,
            error: Some(error),
            meta,
            streaming: false,
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("replies always serialize")
    }

    /// A reply as a device reads it: a non-empty id, and an error whenever
    /// `ok` is false. A success without `result` answered `null`.
    pub fn parse(payload: &[u8]) -> Result<Self, WireError> {
        let reply: Self = serde_json::from_slice(payload)
            .map_err(|err| invalid(format!("reply is not an envelope: {err}")))?;
        if reply.id.is_empty() {
            return Err(invalid("reply id is empty"));
        }
        if !reply.ok && reply.error.is_none() {
            return Err(invalid("a failed reply carries no error"));
        }
        Ok(reply)
    }

    /// The result, or the error of a failed reply.
    pub fn outcome(self) -> Result<Value, ReplyError> {
        match (self.ok, self.error) {
            (true, _) => Ok(self.result.unwrap_or(Value::Null)),
            (false, Some(error)) => Err(error),
            (false, None) => Err(ReplyError::new(ErrorCode::Internal, "no error")),
        }
    }
}

/// The results of a `subscribe` call: `ready`, then one `message` per
/// stream message (or `part`s whose texts join into one), and `end`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum SubscriptionEvent {
    Ready {
        subscription_id: String,
    },
    Message {
        subscription_id: String,
        data: Value,
    },
    Part {
        subscription_id: String,
        text: String,
        #[serde(rename = "final")]
        last: bool,
    },
    End {
        subscription_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<ReplyError>,
    },
}

impl SubscriptionEvent {
    pub fn parse(result: Value) -> Result<Self, WireError> {
        let event: Self = serde_json::from_value(result)
            .map_err(|err| invalid(format!("subscription result: {err}")))?;
        if event.subscription_id().is_empty() {
            return Err(invalid("subscription result has an empty subscriptionId"));
        }
        Ok(event)
    }

    pub fn subscription_id(&self) -> &str {
        match self {
            Self::Ready { subscription_id }
            | Self::Message {
                subscription_id, ..
            }
            | Self::Part {
                subscription_id, ..
            }
            | Self::End {
                subscription_id, ..
            } => subscription_id,
        }
    }
}

/// [`method::CAPABILITIES_UPDATE`] parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CapabilitiesParams {
    pub client_capabilities: Vec<String>,
    pub api_generation: u64,
}

/// [`method::EXCHANGE_TICKET`] parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TicketParams {
    pub device_token: String,
}

/// [`method::REQUEST`] parameters: one router call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestParams {
    /// `GET`, `POST`, `PUT`, `PATCH` or `DELETE`.
    pub method: String,
    /// The URI path as sent on the wire: segments percent-encoded, no query.
    pub path: String,
    /// Query parameters; arrays repeat the key.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub query: Map<String, Value>,
    /// JSON body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<Value>,
    /// Makes a mutating `/v1` call safe to retry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// For uploads (binary frames only): the multipart part the body becomes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload: Option<UploadPart>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UploadPart {
    pub field: String,
    pub file_name: String,
    pub content_type: String,
}

/// [`method::SUBSCRIBE`] parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubscribeParams {
    /// A stream template, e.g. `/streams/tasks/:task_id/runs`.
    pub stream: String,
    /// Path and query parameters by name.
    #[serde(default)]
    pub params: Map<String, Value>,
}

/// [`method::UNSUBSCRIBE`] parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UnsubscribeParams {
    pub subscription_id: String,
}

/// Binary payloads (image uploads and file or image downloads) inside
/// encrypted binary frames. Each frame's plaintext is
///
/// ```text
/// version(1) = 0x01 ‖ u32be(header_len) ‖ header (UTF-8 JSON object, sorted keys) ‖ chunk
/// ```
///
/// A payload spans frames that share an `id` and number their chunks from
/// `seq: 0`; the last has `final: true`. Only the first header carries the
/// envelope (an upload's `request`, a reply's `ok` and [`ReplyHead`]); later
/// ones carry only `{final, id, seq}`. Chunks keep a sealed frame under the
/// listener's 1 MiB message limit.
pub mod binary {
    use super::{invalid, WireError};
    use serde::{Deserialize, Serialize};
    use serde_json::{json, Map, Value};
    use std::collections::BTreeMap;

    pub const VERSION: u8 = 0x01;
    /// Largest body chunk per frame.
    pub const CHUNK_BYTES: usize = 768 * 1024;
    const PREFIX_BYTES: usize = 1 + 4;

    /// JSON with every object's keys sorted, at every depth, whatever order
    /// the maps keep them in.
    enum Sorted<'a> {
        Object(&'a Map<String, Value>),
        Value(&'a Value),
    }

    impl Serialize for Sorted<'_> {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            use serde::ser::{SerializeMap, SerializeSeq};
            match *self {
                Sorted::Object(map) | Sorted::Value(Value::Object(map)) => {
                    let sorted: BTreeMap<&String, &Value> = map.iter().collect();
                    let mut out = serializer.serialize_map(Some(sorted.len()))?;
                    for (key, value) in sorted {
                        out.serialize_entry(key, &Sorted::Value(value))?;
                    }
                    out.end()
                }
                Sorted::Value(Value::Array(items)) => {
                    let mut out = serializer.serialize_seq(Some(items.len()))?;
                    for item in items {
                        out.serialize_element(&Sorted::Value(item))?;
                    }
                    out.end()
                }
                Sorted::Value(other) => other.serialize(serializer),
            }
        }
    }

    /// One frame's plaintext. Header keys are written sorted at every depth.
    pub fn encode(header: &Map<String, Value>, chunk: &[u8]) -> Vec<u8> {
        let header = serde_json::to_vec(&Sorted::Object(header)).expect("headers always serialize");
        let mut out = Vec::with_capacity(PREFIX_BYTES + header.len() + chunk.len());
        out.push(VERSION);
        out.extend_from_slice(&(header.len() as u32).to_be_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(chunk);
        out
    }

    /// Split one frame's plaintext into its header object and body chunk.
    pub fn decode(payload: &[u8]) -> Result<(Map<String, Value>, &[u8]), WireError> {
        if payload.len() < PREFIX_BYTES {
            return Err(invalid("binary frame is shorter than its prefix"));
        }
        if payload[0] != VERSION {
            return Err(invalid(format!(
                "unknown binary frame version {}",
                payload[0]
            )));
        }
        let header_len = u32::from_be_bytes(payload[1..PREFIX_BYTES].try_into().unwrap()) as usize;
        let header_end = PREFIX_BYTES
            .checked_add(header_len)
            .filter(|end| *end <= payload.len())
            .ok_or_else(|| invalid("binary frame header overruns the frame"))?;
        match serde_json::from_slice(&payload[PREFIX_BYTES..header_end]) {
            Ok(Value::Object(header)) => Ok((header, &payload[header_end..])),
            Ok(_) => Err(invalid("binary frame header is not an object")),
            Err(err) => Err(invalid(format!("binary frame header is not JSON: {err}"))),
        }
    }

    /// The frames of one payload: `first` is the envelope of the first
    /// frame's header; `id`, `seq` and `final` are filled in on every frame.
    pub fn frames(id: &str, first: Map<String, Value>, body: &[u8]) -> Vec<Vec<u8>> {
        let chunks: Vec<&[u8]> = if body.is_empty() {
            vec![&[]]
        } else {
            body.chunks(CHUNK_BYTES).collect()
        };
        let last = chunks.len() - 1;
        chunks
            .into_iter()
            .enumerate()
            .map(|(seq, chunk)| {
                let mut header = if seq == 0 { first.clone() } else { Map::new() };
                header.insert("id".into(), json!(id));
                header.insert("seq".into(), json!(seq));
                header.insert("final".into(), json!(seq == last));
                encode(&header, chunk)
            })
            .collect()
    }

    /// The envelope of an upload's first frame: the `request` call whose
    /// params name the multipart part the body becomes.
    pub fn upload_envelope(
        device_token: &str,
        params: &super::RequestParams,
    ) -> Map<String, Value> {
        let mut first = Map::new();
        first.insert("deviceToken".into(), json!(device_token));
        first.insert("method".into(), json!(super::method::REQUEST));
        first.insert(
            "params".into(),
            serde_json::to_value(params).expect("params always serialize"),
        );
        first
    }

    /// One chunk's position in its payload.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Position {
        pub id: String,
        pub seq: u64,
        pub is_final: bool,
    }

    pub fn position(header: &Map<String, Value>) -> Result<Position, WireError> {
        let id = header
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| invalid("binary frame header needs a non-empty id"))?;
        let seq = header
            .get("seq")
            .and_then(Value::as_u64)
            .ok_or_else(|| invalid("binary frame header needs seq"))?;
        let is_final = header
            .get("final")
            .and_then(Value::as_bool)
            .ok_or_else(|| invalid("binary frame header needs final"))?;
        Ok(Position {
            id: id.to_owned(),
            seq,
            is_final,
        })
    }

    /// What a reply's first frame says about the body that follows.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ReplyHead {
        pub status: u16,
        pub content_type: String,
        pub content_length: usize,
    }

    impl ReplyHead {
        /// The envelope of a reply's first frame.
        pub fn envelope(&self) -> Map<String, Value> {
            let mut first = Map::new();
            first.insert("ok".into(), json!(true));
            first.insert(
                "result".into(),
                serde_json::to_value(self).expect("heads always serialize"),
            );
            first
        }

        /// The head of a reply's first frame, refused over `limit` bytes.
        pub fn parse(first: &Map<String, Value>, limit: usize) -> Result<Self, WireError> {
            if first.get("ok").and_then(Value::as_bool) != Some(true) {
                return Err(invalid("binary reply header is not ok"));
            }
            let head: Self = first
                .get("result")
                .cloned()
                .and_then(|result| serde_json::from_value(result).ok())
                .ok_or_else(|| invalid("binary reply header"))?;
            if head.content_length > limit {
                return Err(invalid(format!(
                    "binary reply of {} bytes",
                    head.content_length
                )));
            }
            Ok(head)
        }
    }

    /// Collects one chunked payload: chunks in order, at most `limit` bytes.
    #[derive(Debug)]
    pub struct Assembly {
        /// The first chunk's header.
        pub header: Map<String, Value>,
        pub body: Vec<u8>,
        next_seq: u64,
        limit: usize,
        complete: bool,
    }

    impl Assembly {
        /// Start with chunk 0; `is_final` when it is also the last.
        pub fn start(
            header: Map<String, Value>,
            chunk: &[u8],
            is_final: bool,
            limit: usize,
        ) -> Result<Self, WireError> {
            let mut assembly = Self {
                header,
                body: Vec::new(),
                next_seq: 1,
                limit,
                complete: false,
            };
            assembly.extend(chunk, is_final)?;
            Ok(assembly)
        }

        /// Append chunk `seq`.
        pub fn push(&mut self, seq: u64, chunk: &[u8], is_final: bool) -> Result<(), WireError> {
            if self.complete || seq != self.next_seq {
                return Err(invalid(format!(
                    "expected chunk {}, got {seq}",
                    self.next_seq
                )));
            }
            self.next_seq += 1;
            self.extend(chunk, is_final)
        }

        fn extend(&mut self, chunk: &[u8], is_final: bool) -> Result<(), WireError> {
            if self.body.len() + chunk.len() > self.limit {
                return Err(invalid(format!("payload exceeds {} bytes", self.limit)));
            }
            self.body.extend_from_slice(chunk);
            self.complete = is_final;
            Ok(())
        }

        pub fn is_complete(&self) -> bool {
            self.complete
        }
    }
}

#[cfg(test)]
mod tests {
    use super::binary::{Assembly, ReplyHead, CHUNK_BYTES};
    use super::*;
    use serde_json::json;

    #[test]
    fn requests_parse_in_any_key_order_and_default_params() {
        let request: Request = serde_json::from_value(json!({
            "method": "status.get", "deviceToken": "t", "id": "rpc-1-1",
        }))
        .unwrap();
        assert_eq!(request.id, "rpc-1-1");
        assert_eq!(request.params, Value::Null);
        let extra = json!({"id": "1", "deviceToken": "t", "method": "m", "params": {}, "extra": 1});
        assert!(serde_json::from_value::<Request>(extra).is_err());
    }

    #[test]
    fn replies_need_an_id_and_an_error_when_not_ok() {
        let ok = Reply::parse(br#"{"id":"a","ok":true,"streaming":true}"#).unwrap();
        assert!(ok.streaming);
        assert_eq!(ok.outcome(), Ok(Value::Null));
        for bad in [
            &br#"[]"#[..],
            br#"{"ok":true}"#,
            br#"{"id":"","ok":true}"#,
            br#"{"id":"a"}"#,
            br#"{"id":"a","ok":false}"#,
        ] {
            assert!(
                Reply::parse(bad).is_err(),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn subscription_events_refuse_unknown_types_and_empty_ids() {
        for bad in [
            json!(1),
            json!({"type": "ready"}),
            json!({"type": "ready", "subscriptionId": ""}),
            json!({"type": "other", "subscriptionId": "s"}),
            json!({"type": "message", "subscriptionId": "s"}),
        ] {
            assert!(SubscriptionEvent::parse(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn malformed_binary_frames_are_refused() {
        for payload in [
            vec![],
            vec![1, 0, 0],
            vec![2, 0, 0, 0, 2, b'{', b'}'],
            vec![1, 0, 0, 0, 9, b'{', b'}'],
            vec![1, 0, 0, 0, 2, b'[', b']'],
            vec![1, 0, 0, 0, 1, b'x'],
        ] {
            assert!(binary::decode(&payload).is_err(), "{payload:?}");
        }
    }

    #[test]
    fn large_payloads_are_chunked_with_the_envelope_on_the_first() {
        let body = vec![7u8; CHUNK_BYTES * 2 + 10];
        let head = ReplyHead {
            status: 200,
            content_type: "image/png".into(),
            content_length: body.len(),
        };
        let frames = binary::frames("r", head.envelope(), &body);
        assert_eq!(frames.len(), 3);
        let mut assembly: Option<Assembly> = None;
        for (index, frame) in frames.iter().enumerate() {
            assert!(frame.len() < 1024 * 1024);
            let (header, chunk) = binary::decode(frame).unwrap();
            let position = binary::position(&header).unwrap();
            assert_eq!((position.id.as_str(), position.seq), ("r", index as u64));
            assert_eq!(header.contains_key("ok"), index == 0);
            match assembly.as_mut() {
                None => {
                    assert_eq!(ReplyHead::parse(&header, body.len()).unwrap(), head);
                    assembly =
                        Some(Assembly::start(header, chunk, position.is_final, body.len()).unwrap())
                }
                Some(assembly) => assembly
                    .push(position.seq, chunk, position.is_final)
                    .unwrap(),
            }
        }
        let assembly = assembly.unwrap();
        assert!(assembly.is_complete());
        assert_eq!(assembly.body, body);
    }

    #[test]
    fn assemblies_take_chunks_in_order_up_to_the_limit() {
        let mut skipped = Assembly::start(Map::new(), b"ab", false, 5).unwrap();
        assert!(skipped.push(2, b"c", true).is_err(), "skipped chunk 1");
        let mut assembly = Assembly::start(Map::new(), b"ab", false, 5).unwrap();
        assembly.push(1, b"cd", false).unwrap();
        assert_eq!(assembly.body, b"abcd");
        assert!(assembly.push(2, b"ef", true).is_err(), "over the limit");
        let mut done = Assembly::start(Map::new(), b"a", true, 5).unwrap();
        assert!(done.push(1, b"b", true).is_err(), "after the final chunk");
        assert!(Assembly::start(Map::new(), b"abcdef", true, 5).is_err());
    }

    #[test]
    fn reply_heads_over_the_limit_or_not_ok_are_refused() {
        let head = ReplyHead {
            status: 200,
            content_type: "image/png".into(),
            content_length: 9,
        };
        assert!(ReplyHead::parse(&head.envelope(), 8).is_err());
        let mut failed = head.envelope();
        failed.insert("ok".into(), json!(false));
        assert!(ReplyHead::parse(&failed, 9).is_err());
    }
}
