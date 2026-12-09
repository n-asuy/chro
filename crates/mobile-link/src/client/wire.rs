//! The plaintext inside encrypted frames (architecture doc §4): the RPC
//! envelopes of text frames, the layout of binary frames, the results of a
//! `subscribe` call and the `request` RPC that carries one router call.
use super::error::{LinkError, RpcError};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// `{id, deviceToken, method, params}`.
pub(crate) fn request_envelope(
    id: &str,
    device_token: &str,
    method: &str,
    params: &Value,
) -> Vec<u8> {
    let mut out = format!(
        r#"{{"id":{},"deviceToken":{},"method":{},"params":"#,
        quote(id),
        quote(device_token),
        quote(method)
    )
    .into_bytes();
    serde_json::to_writer(&mut out, params).expect("JSON values always serialize");
    out.push(b'}');
    out
}

pub(crate) fn quote(s: &str) -> String {
    serde_json::to_string(s).expect("strings always serialize")
}

/// `{id, ok, result|error, _meta, streaming?}`.
#[derive(Debug, PartialEq)]
pub(crate) struct Response {
    pub id: String,
    pub streaming: bool,
    pub outcome: Result<Value, RpcError>,
}

impl Response {
    pub fn parse(payload: &[u8]) -> Result<Self, LinkError> {
        let malformed = |what: &str| LinkError::MalformedResponse(what.to_owned());
        let v: Value = serde_json::from_slice(payload).map_err(|_| malformed("not JSON"))?;
        let object = v
            .as_object()
            .ok_or_else(|| malformed("not a JSON object"))?;
        let id = object
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| malformed("id"))?
            .to_owned();
        let ok = object
            .get("ok")
            .and_then(Value::as_bool)
            .ok_or_else(|| malformed("ok"))?;
        let streaming = object
            .get("streaming")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let outcome = if ok {
            Ok(object.get("result").cloned().unwrap_or(Value::Null))
        } else {
            let error = object
                .get("error")
                .and_then(Value::as_object)
                .ok_or_else(|| malformed("error"))?;
            Err(rpc_error(error).ok_or_else(|| malformed("error"))?)
        };
        Ok(Self {
            id,
            streaming,
            outcome,
        })
    }
}

fn rpc_error(error: &Map<String, Value>) -> Option<RpcError> {
    Some(RpcError {
        code: error.get("code")?.as_str()?.to_owned(),
        message: error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        data: error.get("data").filter(|d| !d.is_null()).cloned(),
    })
}

/// The results of a `subscribe` call: `ready`, then one `message` per stream
/// message (or `part`s whose texts join into one), and `end`.
#[derive(Debug, PartialEq)]
pub(crate) enum SubscriptionResult {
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
        last: bool,
    },
    End {
        subscription_id: String,
        error: Option<RpcError>,
    },
}

impl SubscriptionResult {
    pub fn parse(result: Value) -> Result<Self, LinkError> {
        let malformed = |what: &str| LinkError::MalformedResponse(what.to_owned());
        let Value::Object(mut object) = result else {
            return Err(malformed("subscription result"));
        };
        let subscription_id = object
            .get("subscriptionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| malformed("subscriptionId"))?
            .to_owned();
        match object.get("type").and_then(Value::as_str) {
            Some("ready") => Ok(Self::Ready { subscription_id }),
            Some("message") => Ok(Self::Message {
                subscription_id,
                data: object.remove("data").ok_or_else(|| malformed("data"))?,
            }),
            Some("part") => Ok(Self::Part {
                subscription_id,
                text: object
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| malformed("part"))?
                    .to_owned(),
                last: object
                    .get("final")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| malformed("part"))?,
            }),
            Some("end") => Ok(Self::End {
                subscription_id,
                error: match object.get("error") {
                    None | Some(Value::Null) => None,
                    Some(Value::Object(e)) => {
                        Some(rpc_error(e).ok_or_else(|| malformed("end error"))?)
                    }
                    Some(_) => return Err(malformed("end error")),
                },
            }),
            Some(other) => Err(LinkError::MalformedResponse(format!(
                "subscription result type {other}"
            ))),
            None => Err(malformed("subscription result")),
        }
    }
}

/// The plaintext of a kind=binary frame:
/// `0x01 ‖ u32be(header_len) ‖ header (UTF-8 JSON object) ‖ chunk`.
/// One payload spans frames that share an `id`; `seq` counts from 0 and the
/// last frame has `final: true`. Only the first header carries the envelope.
pub(crate) mod binary {
    use super::*;

    const VERSION: u8 = 0x01;
    /// Largest chunk per frame, so a sealed frame stays under the host's 1 MiB limit.
    pub const CHUNK_BYTES: usize = 768 * 1024;
    /// The host's cap on a binary reply (`MAX_BINARY_REPLY_BYTES`).
    pub const MAX_REPLY_BYTES: usize = 8 * 1024 * 1024;

    pub fn encode(header: &Map<String, Value>, chunk: &[u8]) -> Vec<u8> {
        // Sorted keys, as the host's own encoder writes them.
        let sorted: BTreeMap<&String, &Value> = header.iter().collect();
        let json = serde_json::to_vec(&sorted).expect("JSON values always serialize");
        let mut out = Vec::with_capacity(5 + json.len() + chunk.len());
        out.push(VERSION);
        out.extend((json.len() as u32).to_be_bytes());
        out.extend(json);
        out.extend(chunk);
        out
    }

    pub fn decode(payload: &[u8]) -> Result<(Map<String, Value>, &[u8]), LinkError> {
        let malformed = |what: &str| LinkError::MalformedResponse(format!("binary frame {what}"));
        if payload.len() < 5 {
            return Err(malformed("shorter than its prefix"));
        }
        if payload[0] != VERSION {
            return Err(malformed("version"));
        }
        let length = u32::from_be_bytes(payload[1..5].try_into().unwrap()) as usize;
        let end = 5usize
            .checked_add(length)
            .filter(|end| *end <= payload.len())
            .ok_or_else(|| malformed("header overruns the frame"))?;
        match serde_json::from_slice(&payload[5..end]) {
            Ok(Value::Object(header)) => Ok((header, &payload[end..])),
            _ => Err(malformed("header is not a JSON object")),
        }
    }

    /// The frames of one upload; the first header is the `request` envelope.
    pub fn upload_frames(
        id: &str,
        device_token: &str,
        params: &Value,
        body: &[u8],
    ) -> Vec<Vec<u8>> {
        let chunks: Vec<&[u8]> = if body.is_empty() {
            vec![&[]]
        } else {
            body.chunks(CHUNK_BYTES).collect()
        };
        let count = chunks.len();
        chunks
            .into_iter()
            .enumerate()
            .map(|(seq, chunk)| {
                let mut header = Map::new();
                header.insert("id".into(), json!(id));
                header.insert("seq".into(), json!(seq));
                header.insert("final".into(), json!(seq == count - 1));
                if seq == 0 {
                    header.insert("deviceToken".into(), json!(device_token));
                    header.insert("method".into(), json!("request"));
                    header.insert("params".into(), params.clone());
                }
                encode(&header, chunk)
            })
            .collect()
    }

    /// A `request` answered in binary frames.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Reply {
        pub status: u16,
        pub content_type: String,
        pub data: Vec<u8>,
    }

    /// Collects one binary reply: chunks in order adding up to `contentLength`.
    #[derive(Debug)]
    pub struct Assembly {
        status: u16,
        content_type: String,
        content_length: usize,
        body: Vec<u8>,
        next_seq: u64,
        complete: bool,
    }

    impl Assembly {
        pub fn first(header: &Map<String, Value>, chunk: &[u8]) -> Result<Self, LinkError> {
            let malformed = || LinkError::MalformedResponse("binary reply header".into());
            if header.get("ok").and_then(Value::as_bool) != Some(true) {
                return Err(malformed());
            }
            let result = header
                .get("result")
                .and_then(Value::as_object)
                .ok_or_else(malformed)?;
            let status = result
                .get("status")
                .and_then(Value::as_u64)
                .and_then(|s| u16::try_from(s).ok())
                .ok_or_else(malformed)?;
            let content_type = result
                .get("contentType")
                .and_then(Value::as_str)
                .ok_or_else(malformed)?
                .to_owned();
            let content_length = result
                .get("contentLength")
                .and_then(Value::as_u64)
                .ok_or_else(malformed)? as usize;
            if content_length > MAX_REPLY_BYTES {
                return Err(LinkError::MalformedResponse(format!(
                    "binary reply of {content_length} bytes"
                )));
            }
            let mut assembly = Self {
                status,
                content_type,
                content_length,
                body: Vec::with_capacity(content_length),
                next_seq: 1,
                complete: false,
            };
            assembly.add(
                chunk,
                header.get("final").and_then(Value::as_bool) == Some(true),
            )?;
            Ok(assembly)
        }

        pub fn append(&mut self, seq: u64, chunk: &[u8], last: bool) -> Result<(), LinkError> {
            if self.complete || seq != self.next_seq {
                return Err(LinkError::MalformedResponse(format!(
                    "binary reply chunk {seq}, expected {}",
                    self.next_seq
                )));
            }
            self.next_seq += 1;
            self.add(chunk, last)
        }

        fn add(&mut self, chunk: &[u8], last: bool) -> Result<(), LinkError> {
            if self.body.len() + chunk.len() > self.content_length {
                return Err(LinkError::MalformedResponse(
                    "binary reply longer than its contentLength".into(),
                ));
            }
            self.body.extend_from_slice(chunk);
            if last {
                if self.body.len() != self.content_length {
                    return Err(LinkError::MalformedResponse(
                        "binary reply shorter than its contentLength".into(),
                    ));
                }
                self.complete = true;
            }
            Ok(())
        }

        pub fn is_complete(&self) -> bool {
            self.complete
        }

        pub fn into_reply(self) -> Reply {
            Reply {
                status: self.status,
                content_type: self.content_type,
                data: self.body,
            }
        }
    }
}

/// The answer to one call: a text result, or a body sent in binary frames.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Reply {
    Text(Value),
    Binary(binary::Reply),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl HttpMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }
}

/// One HTTP call to the desktop's router, carried by the `request` RPC.
#[derive(Clone, Debug, PartialEq)]
pub struct RawRequest {
    pub method: HttpMethod,
    /// The URI path as sent: each segment already percent-encoded, no `?` or `#`.
    pub path: String,
    pub query: BTreeMap<String, String>,
    /// Sent as the `application/json` body.
    pub body: Option<Value>,
    /// Makes a mutating `/v1` call safe to repeat (the server's `idempotency-key`).
    pub request_id: Option<String>,
}

impl RawRequest {
    pub fn get(path: impl Into<String>) -> Self {
        Self::new(HttpMethod::Get, path)
    }

    pub fn new(method: HttpMethod, path: impl Into<String>) -> Self {
        Self {
            method,
            path: path.into(),
            query: BTreeMap::new(),
            body: None,
            request_id: None,
        }
    }

    pub fn query(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.query.insert(key.into(), value.into());
        self
    }

    pub fn body(mut self, body: Value) -> Self {
        self.body = Some(body);
        self
    }

    pub fn request_id(mut self, id: impl Into<String>) -> Self {
        self.request_id = Some(id.into());
        self
    }

    /// `/seg/seg/...` with each raw segment percent-encoded on its own; `:`
    /// and `@` stay literal as the server's router expects.
    pub fn path<S: AsRef<str>>(segments: &[S]) -> String {
        segments
            .iter()
            .map(|segment| format!("/{}", encode_segment(segment.as_ref())))
            .collect()
    }

    /// The `request` params `{method, path, query?, body?, requestId?, upload?}`.
    pub(crate) fn params(&self, upload: Option<(&str, &str)>) -> Value {
        let mut object = Map::new();
        object.insert("method".into(), json!(self.method.as_str()));
        object.insert("path".into(), json!(self.path));
        if !self.query.is_empty() {
            object.insert("query".into(), json!(self.query));
        }
        if let Some(body) = &self.body {
            object.insert("body".into(), body.clone());
        }
        if let Some(id) = &self.request_id {
            object.insert("requestId".into(), json!(id));
        }
        if let Some((file_name, content_type)) = upload {
            object.insert(
                "upload".into(),
                json!({"field": UPLOAD_FIELD, "fileName": file_name, "contentType": content_type}),
            );
        }
        Value::Object(object)
    }
}

/// The multipart field every image upload route reads.
pub(crate) const UPLOAD_FIELD: &str = "image";

/// Percent-encodes everything outside RFC 3986's path characters, plus `/`.
pub(crate) fn encode_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        let allowed = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'.'
                    | b'_'
                    | b'~'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b':'
                    | b'@'
            );
        if allowed {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The router's answer, in the shape the host chose by `Content-Type`. An HTTP
/// error status is an answer too: it is returned, not thrown.
#[derive(Clone, Debug, PartialEq)]
pub enum RawResponse {
    /// `application/json` (or `+json`); `Null` when the response had no body.
    Json { status: u16, body: Value },
    /// `text/*` up to 4 MiB (plain-text errors, Markdown, HTML).
    Text {
        status: u16,
        content_type: String,
        text: String,
    },
    /// Anything else (images, files), reassembled from binary frames.
    Binary {
        status: u16,
        content_type: String,
        data: Vec<u8>,
    },
}

impl RawResponse {
    pub fn status(&self) -> u16 {
        match self {
            Self::Json { status, .. } | Self::Text { status, .. } | Self::Binary { status, .. } => {
                *status
            }
        }
    }

    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status())
    }

    /// A text result: `{status, body}` or `{status, contentType, text}`.
    pub(crate) fn from_text(result: Value) -> Result<Self, LinkError> {
        let malformed = |what: &str| LinkError::MalformedResponse(what.to_owned());
        let Value::Object(mut object) = result else {
            return Err(malformed("request result is not {status, ...}"));
        };
        let status = object
            .get("status")
            .and_then(Value::as_u64)
            .and_then(|s| u16::try_from(s).ok())
            .ok_or_else(|| malformed("request result is not {status, ...}"))?;
        if let (Some(Value::String(content_type)), Some(Value::String(text))) =
            (object.get("contentType"), object.get("text"))
        {
            return Ok(Self::Text {
                status,
                content_type: content_type.clone(),
                text: text.clone(),
            });
        }
        let body = object
            .remove("body")
            .ok_or_else(|| malformed("request result has neither body nor text"))?;
        Ok(Self::Json { status, body })
    }

    pub(crate) fn from_reply(reply: Reply) -> Result<Self, LinkError> {
        match reply {
            Reply::Text(result) => Self::from_text(result),
            Reply::Binary(binary) => Ok(Self::Binary {
                status: binary.status,
                content_type: binary.content_type,
                data: binary.data,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::binary::{Assembly, CHUNK_BYTES, MAX_REPLY_BYTES};
    use super::*;

    #[test]
    fn request_envelope_keeps_the_key_order() {
        let bytes = request_envelope("rpc-1-2", "tok", "status.get", &json!({"probe": true}));
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            r#"{"id":"rpc-1-2","deviceToken":"tok","method":"status.get","params":{"probe":true}}"#
        );
    }

    #[test]
    fn responses_parse_results_errors_and_streaming() {
        let ok = Response::parse(br#"{"id":"a","ok":true,"result":{"x":1},"_meta":{}}"#).unwrap();
        assert_eq!(ok.outcome, Ok(json!({"x": 1})));
        assert!(!ok.streaming);
        let streaming = Response::parse(br#"{"id":"a","ok":true,"streaming":true}"#).unwrap();
        assert!(streaming.streaming);
        assert_eq!(streaming.outcome, Ok(Value::Null));
        let failed = Response::parse(
            br#"{"id":"a","ok":false,"error":{"code":"forbidden","message":"no","data":{"k":1}}}"#,
        )
        .unwrap();
        assert_eq!(
            failed.outcome,
            Err(RpcError {
                code: "forbidden".into(),
                message: "no".into(),
                data: Some(json!({"k": 1}))
            })
        );
        for bad in [
            &br#"[]"#[..],
            br#"{"ok":true}"#,
            br#"{"id":"","ok":true}"#,
            br#"{"id":"a"}"#,
            br#"{"id":"a","ok":false}"#,
        ] {
            assert!(
                Response::parse(bad).is_err(),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn subscription_results() {
        assert_eq!(
            SubscriptionResult::parse(json!({"type":"ready","subscriptionId":"s"})).unwrap(),
            SubscriptionResult::Ready {
                subscription_id: "s".into()
            }
        );
        assert_eq!(
            SubscriptionResult::parse(
                json!({"type":"message","subscriptionId":"s","data":{"type":"finished"}})
            )
            .unwrap(),
            SubscriptionResult::Message {
                subscription_id: "s".into(),
                data: json!({"type":"finished"})
            }
        );
        assert_eq!(
            SubscriptionResult::parse(
                json!({"type":"part","subscriptionId":"s","text":"{\"a\"","final":false})
            )
            .unwrap(),
            SubscriptionResult::Part {
                subscription_id: "s".into(),
                text: "{\"a\"".into(),
                last: false
            }
        );
        assert_eq!(
            SubscriptionResult::parse(
                json!({"type":"end","subscriptionId":"s","error":{"code":"gone","message":"m"}})
            )
            .unwrap(),
            SubscriptionResult::End {
                subscription_id: "s".into(),
                error: Some(RpcError {
                    code: "gone".into(),
                    message: "m".into(),
                    data: None
                })
            }
        );
        for bad in [
            json!(1),
            json!({"type":"ready"}),
            json!({"type":"other","subscriptionId":"s"}),
            json!({"type":"message","subscriptionId":"s"}),
        ] {
            assert!(SubscriptionResult::parse(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn binary_layout_is_version_length_header_chunk() {
        let mut header = Map::new();
        header.insert("seq".into(), json!(0));
        header.insert("id".into(), json!("r"));
        header.insert("final".into(), json!(true));
        let frame = binary::encode(&header, &[0xAA, 0xBB]);
        let json = br#"{"final":true,"id":"r","seq":0}"#;
        assert_eq!(frame[0], 1);
        assert_eq!(&frame[1..5], &(json.len() as u32).to_be_bytes());
        assert_eq!(&frame[5..5 + json.len()], json);
        assert_eq!(&frame[frame.len() - 2..], &[0xAA, 0xBB]);
        let (decoded, chunk) = binary::decode(&frame).unwrap();
        assert_eq!(decoded["id"], "r");
        assert_eq!(chunk, &[0xAA, 0xBB]);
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
    fn uploads_split_into_chunks_with_the_envelope_on_the_first() {
        let body: Vec<u8> = (0..CHUNK_BYTES * 2 + 10).map(|i| i as u8).collect();
        let params = json!({"method":"POST","path":"/rpc/images/upload","upload":{"contentType":"image/png","field":"image","fileName":"IMG_0412.png"}});
        let frames = binary::upload_frames("rpc-7-1", "tok", &params, &body);
        assert_eq!(frames.len(), 3);
        let mut collected = Vec::new();
        for (seq, frame) in frames.iter().enumerate() {
            let (header, chunk) = binary::decode(frame).unwrap();
            assert_eq!(header["id"], "rpc-7-1");
            assert_eq!(header["seq"], seq);
            assert_eq!(header["final"], seq == 2);
            let keys: Vec<&str> = header.keys().map(String::as_str).collect();
            if seq == 0 {
                assert_eq!(header["deviceToken"], "tok");
                assert_eq!(header["method"], "request");
                assert_eq!(header["params"], params);
                assert_eq!(keys.len(), 6);
            } else {
                assert_eq!(keys.len(), 3);
            }
            assert!(chunk.len() <= CHUNK_BYTES);
            collected.extend_from_slice(chunk);
        }
        assert_eq!(collected, body);
        let empty = binary::upload_frames("u", "t", &json!({}), &[]);
        assert_eq!(empty.len(), 1);
        assert_eq!(binary::decode(&empty[0]).unwrap().0["final"], true);
    }

    fn first(length: usize, ok: bool, last: bool) -> Map<String, Value> {
        json!({"id":"r","seq":0,"final":last,"ok":ok,"result":{"status":200,"contentType":"image/png","contentLength":length}})
            .as_object()
            .unwrap()
            .clone()
    }

    #[test]
    fn binary_replies_reassemble_in_order_and_enforce_their_length() {
        let mut assembly = Assembly::first(&first(5, true, false), &[1, 2]).unwrap();
        assert!(!assembly.is_complete());
        assembly.append(1, &[3, 4], false).unwrap();
        assembly.append(2, &[5], true).unwrap();
        assert!(assembly.is_complete());
        assert_eq!(
            assembly.into_reply(),
            binary::Reply {
                status: 200,
                content_type: "image/png".into(),
                data: vec![1, 2, 3, 4, 5]
            }
        );
        let mut skipped = Assembly::first(&first(4, true, false), &[1]).unwrap();
        assert!(skipped.append(2, &[2], true).is_err());
        let mut repeated = Assembly::first(&first(4, true, false), &[1]).unwrap();
        assert!(repeated.append(0, &[2], true).is_err());
        let mut short = Assembly::first(&first(3, true, false), &[1]).unwrap();
        assert!(short.append(1, &[2], true).is_err());
        let mut long = Assembly::first(&first(2, true, false), &[1]).unwrap();
        assert!(long.append(1, &[2, 3], false).is_err());
        assert!(Assembly::first(&first(MAX_REPLY_BYTES + 1, true, false), &[]).is_err());
        assert!(Assembly::first(&first(0, false, true), &[]).is_err());
        assert!(Assembly::first(
            json!({"id":"r","seq":0,"final":true}).as_object().unwrap(),
            &[]
        )
        .is_err());
    }

    #[test]
    fn request_params_carry_only_the_parts_present() {
        let request = RawRequest::new(HttpMethod::Put, "/rpc/projects/p1/file")
            .query("path", "a b.md")
            .body(json!({"content": "x"}))
            .request_id("rid-1");
        assert_eq!(
            request.params(None),
            json!({"method":"PUT","path":"/rpc/projects/p1/file","query":{"path":"a b.md"},"body":{"content":"x"},"requestId":"rid-1"})
        );
        assert_eq!(
            RawRequest::get("/rpc/projects").params(None),
            json!({"method":"GET","path":"/rpc/projects"})
        );
        assert_eq!(
            RawRequest::new(HttpMethod::Post, "/rpc/images/upload")
                .params(Some(("a.png", "image/png"))),
            json!({"method":"POST","path":"/rpc/images/upload","upload":{"field":"image","fileName":"a.png","contentType":"image/png"}})
        );
    }

    #[test]
    fn path_segments_are_percent_encoded_one_by_one() {
        assert_eq!(
            RawRequest::path(&["rpc", "projects", "a/b c", "file"]),
            "/rpc/projects/a%2Fb%20c/file"
        );
        assert_eq!(
            RawRequest::path(&["rpc", "tasks", "path:x@y?#"]),
            "/rpc/tasks/path:x@y%3F%23"
        );
    }

    #[test]
    fn the_three_result_shapes_decode() {
        assert_eq!(
            RawResponse::from_text(json!({"status":200,"body":{"a":1}})).unwrap(),
            RawResponse::Json {
                status: 200,
                body: json!({"a":1})
            }
        );
        assert_eq!(
            RawResponse::from_text(json!({"status":204,"body":null})).unwrap(),
            RawResponse::Json {
                status: 204,
                body: Value::Null
            }
        );
        assert_eq!(
            RawResponse::from_text(json!({"status":404,"contentType":"text/plain; charset=utf-8","text":"Task not found"})).unwrap(),
            RawResponse::Text { status: 404, content_type: "text/plain; charset=utf-8".into(), text: "Task not found".into() }
        );
        assert!(RawResponse::from_text(json!({"status":200})).is_err());
        assert!(RawResponse::from_text(json!([1])).is_err());
        assert!(RawResponse::Json {
            status: 201,
            body: json!({})
        }
        .is_success());
        assert!(!RawResponse::Text {
            status: 500,
            content_type: "text/plain".into(),
            text: "boom".into()
        }
        .is_success());
    }
}
