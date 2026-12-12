//! One router call carried by the `request` RPC (the envelopes, subscription
//! results and binary layout are `crate::wire`'s): the call, its answer in
//! the shape the host chose, and the reassembly of a binary answer.
use super::error::LinkError;
use crate::routes::{DeviceRoute, HttpMethod};
use crate::wire::{binary, RequestParams, UploadPart, MAX_BINARY_REPLY_BYTES};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// A `request` answered in binary frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BinaryReply {
    pub status: u16,
    pub content_type: String,
    pub data: Vec<u8>,
}

/// Collects one binary reply: chunks in order adding up to `contentLength`.
#[derive(Debug)]
pub(crate) struct ReplyAssembly {
    head: binary::ReplyHead,
    chunks: binary::Assembly,
}

impl ReplyAssembly {
    pub fn first(header: Map<String, Value>, chunk: &[u8], last: bool) -> Result<Self, LinkError> {
        let head = binary::ReplyHead::parse(&header, MAX_BINARY_REPLY_BYTES).map_err(malformed)?;
        let chunks =
            binary::Assembly::start(header, chunk, last, head.content_length).map_err(malformed)?;
        let assembly = Self { head, chunks };
        assembly.check_length()?;
        Ok(assembly)
    }

    pub fn append(&mut self, seq: u64, chunk: &[u8], last: bool) -> Result<(), LinkError> {
        self.chunks.push(seq, chunk, last).map_err(malformed)?;
        self.check_length()
    }

    /// A finished reply must carry exactly the length its head announced.
    fn check_length(&self) -> Result<(), LinkError> {
        if self.chunks.is_complete() && self.chunks.body.len() != self.head.content_length {
            return Err(LinkError::MalformedResponse(
                "binary reply shorter than its contentLength".into(),
            ));
        }
        Ok(())
    }

    pub fn is_complete(&self) -> bool {
        self.chunks.is_complete()
    }

    pub fn into_reply(self) -> BinaryReply {
        BinaryReply {
            status: self.head.status,
            content_type: self.head.content_type,
            data: self.chunks.body,
        }
    }
}

pub(crate) fn malformed(error: crate::wire::WireError) -> LinkError {
    LinkError::MalformedResponse(error.0)
}

/// The answer to one call: a text result, or a body sent in binary frames.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Reply {
    Text(Value),
    Binary(BinaryReply),
}

/// One HTTP call to the desktop's router, carried by the `request` RPC.
/// Built only from a route of the phone's catalog (`crate::routes`) or an
/// operator API route, never from a hand-written path.
#[derive(Clone, Debug, PartialEq)]
pub struct RawRequest {
    method: HttpMethod,
    /// The URI path as sent: each segment already percent-encoded, no `?` or `#`.
    path: String,
    query: BTreeMap<String, String>,
    /// Sent as the `application/json` body.
    body: Option<Value>,
    /// Makes a mutating `/v1` call safe to repeat (the server's `idempotency-key`).
    request_id: Option<String>,
}

impl RawRequest {
    /// A call to `route` with its `:name` segments filled from `params`.
    pub fn route(route: &DeviceRoute, params: &[&str]) -> Self {
        Self::new(route.method, route.path(params))
    }

    /// A call to an operator API route (`/v1/...`), whose typed constants
    /// live in the operator contract; `path` is its filled template.
    pub fn operator(method: HttpMethod, path: String) -> Self {
        assert!(path.starts_with("/v1/"), "not an operator API path: {path}");
        Self::new(method, path)
    }

    fn new(method: HttpMethod, path: String) -> Self {
        Self {
            method,
            path,
            query: BTreeMap::new(),
            body: None,
            request_id: None,
        }
    }

    pub fn method(&self) -> HttpMethod {
        self.method
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn query(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.query.insert(key.into(), value.into());
        self
    }

    /// The JSON body: a contract request type.
    pub fn body(mut self, body: &impl Serialize) -> Self {
        self.body = Some(serde_json::to_value(body).expect("request bodies always serialize"));
        self
    }

    pub fn request_id(mut self, id: impl Into<String>) -> Self {
        self.request_id = Some(id.into());
        self
    }

    /// The `request` params `{method, path, query?, body?, requestId?, upload?}`.
    pub(crate) fn params(&self, upload: Option<(&str, &str)>) -> RequestParams {
        RequestParams {
            method: self.method.as_str().to_owned(),
            path: self.path.clone(),
            query: self
                .query
                .iter()
                .map(|(key, value)| (key.clone(), json!(value)))
                .collect(),
            body: self.body.clone(),
            request_id: self.request_id.clone(),
            upload: upload.map(|(file_name, content_type)| UploadPart {
                field: UPLOAD_FIELD.into(),
                file_name: file_name.into(),
                content_type: content_type.into(),
            }),
        }
    }
}

/// The multipart field every image upload route reads.
pub(crate) const UPLOAD_FIELD: &str = "image";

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
    use super::*;

    fn first(length: usize, ok: bool, last: bool) -> Map<String, Value> {
        json!({"id":"r","seq":0,"final":last,"ok":ok,"result":{"status":200,"contentType":"image/png","contentLength":length}})
            .as_object()
            .unwrap()
            .clone()
    }

    fn start(length: usize, last: bool, chunk: &[u8]) -> Result<ReplyAssembly, LinkError> {
        ReplyAssembly::first(first(length, true, last), chunk, last)
    }

    #[test]
    fn binary_replies_reassemble_in_order_and_enforce_their_length() {
        let mut assembly = start(5, false, &[1, 2]).unwrap();
        assert!(!assembly.is_complete());
        assembly.append(1, &[3, 4], false).unwrap();
        assembly.append(2, &[5], true).unwrap();
        assert!(assembly.is_complete());
        assert_eq!(
            assembly.into_reply(),
            BinaryReply {
                status: 200,
                content_type: "image/png".into(),
                data: vec![1, 2, 3, 4, 5]
            }
        );
        let mut skipped = start(4, false, &[1]).unwrap();
        assert!(skipped.append(2, &[2], true).is_err());
        let mut repeated = start(4, false, &[1]).unwrap();
        assert!(repeated.append(0, &[2], true).is_err());
        let mut short = start(3, false, &[1]).unwrap();
        assert!(short.append(1, &[2], true).is_err());
        let mut long = start(2, false, &[1]).unwrap();
        assert!(long.append(1, &[2, 3], false).is_err());
        assert!(start(MAX_BINARY_REPLY_BYTES + 1, false, &[]).is_err());
        assert!(start(2, true, &[1]).is_err(), "final before its length");
        assert!(ReplyAssembly::first(first(0, false, true), &[], true).is_err());
        assert!(ReplyAssembly::first(
            json!({"id":"r","seq":0,"final":true})
                .as_object()
                .unwrap()
                .clone(),
            &[],
            true
        )
        .is_err());
    }

    #[test]
    fn request_params_carry_only_the_parts_present() {
        let request = RawRequest::route(&crate::routes::FILE_WRITE.project, &["p1"])
            .query("path", "a b.md")
            .body(&json!({"content": "x"}))
            .request_id("rid-1");
        let params =
            |request: RawRequest, upload| serde_json::to_value(request.params(upload)).unwrap();
        assert_eq!(
            params(request, None),
            json!({"method":"PUT","path":"/rpc/projects/p1/file","query":{"path":"a b.md"},"body":{"content":"x"},"requestId":"rid-1"})
        );
        assert_eq!(
            params(RawRequest::route(&crate::routes::PROJECTS, &[]), None),
            json!({"method":"GET","path":"/rpc/projects"})
        );
        assert_eq!(
            params(
                RawRequest::route(&crate::routes::IMAGES_UPLOAD, &[]),
                Some(("a.png", "image/png"))
            ),
            json!({"method":"POST","path":"/rpc/images/upload","upload":{"field":"image","fileName":"a.png","contentType":"image/png"}})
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
