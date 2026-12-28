//! The client side of the Hermes agent's HTTP API (0.23 and later), the
//! protocol chro speaks to a remote host: capabilities, run submission, the
//! run's event stream, its pollable status, approval answers and stop.
//!
//! The host keeps a run's events numbered for a while, so a dropped stream is
//! resumed with `Last-Event-ID`; once the host has dropped them, only the
//! run's status is left to follow. The host keeps the conversation of each
//! session id, so a run carries only its new input.

use std::{fmt, time::Duration};

use futures::{stream::BoxStream, StreamExt};
use reqwest::{Client, Method, StatusCode, Url};
use serde::Serialize;
use serde_json::{json, Value};
use server_contract::RemoteHostStatus;

/// Requests other than the event stream end within this.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Why a call to the host did not succeed.
#[derive(Debug)]
pub enum ApiError {
    /// No answer: the host is down, asleep or off the network.
    Unreachable(String),
    /// The host refused the key.
    Unauthorized,
    /// The host does not know the run (it restarted, or swept it).
    NotFound,
    /// The host has too many runs going.
    Busy,
    /// Any other answer.
    Status(StatusCode, String),
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(detail) => write!(f, "The remote host did not answer ({detail})"),
            Self::Unauthorized => f.write_str("The remote host refused the API key"),
            Self::NotFound => f.write_str("The remote host no longer has this run"),
            Self::Busy => f.write_str("The remote host is running too many turns; try again"),
            Self::Status(status, detail) => {
                write!(f, "The remote host answered {status}")?;
                if !detail.is_empty() {
                    write!(f, ": {detail}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for ApiError {}

impl ApiError {
    /// Whether waiting and asking again may succeed.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Unreachable(_) | Self::Busy => true,
            Self::Status(status, _) => status.is_server_error(),
            Self::Unauthorized | Self::NotFound => false,
        }
    }
}

/// How a person answered an approval the host asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalChoice {
    /// Run this command once.
    Once,
    Deny,
}

/// The answer to one approval request. The host matches it to the request
/// by the request's id and the execution it was raised in, when the request
/// carried them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ApprovalAnswer {
    pub choice: ApprovalChoice,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_generation: Option<i64>,
}

/// A run to start on the host.
#[derive(Clone, Debug, Serialize)]
pub struct StartRun {
    pub input: String,
    /// The host's conversation key. chro passes the session's id; the host
    /// continues the conversation it keeps under it.
    pub session_id: String,
}

/// One event of a run's stream: its id, by which a stream resumes, and its
/// JSON text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamEvent {
    pub id: Option<String>,
    pub data: String,
}

/// The remote driver consumes one event dialect for both transports.
/// Keep its existing type name at the driver boundary.
pub type HermesApi = RemoteApi;

#[derive(Clone, Debug)]
pub enum RemoteApi {
    Http(HttpApi),
    Ssh(super::ssh::Ssh),
}

impl RemoteApi {
    pub fn new(base_url: &str, key: &str, stale_stream: Duration) -> anyhow::Result<Self> {
        HttpApi::new(base_url, key, stale_stream).map(Self::Http)
    }

    pub async fn probe(&self) -> RemoteHostStatus {
        match self {
            Self::Http(api) => api.probe().await,
            Self::Ssh(ssh) => ssh.probe().await.status,
        }
    }

    pub async fn start_run(&self, run: &StartRun, id: &str) -> Result<String, ApiError> {
        match self {
            Self::Http(api) => api.start_run(run, id).await,
            Self::Ssh(ssh) => ssh.start_run(run, id).await,
        }
    }

    pub async fn events(
        &self,
        id: &str,
        after: Option<&str>,
    ) -> Result<BoxStream<'static, Result<StreamEvent, ApiError>>, ApiError> {
        match self {
            Self::Http(api) => api.events(id, after).await,
            Self::Ssh(ssh) => ssh.events(id, after).await,
        }
    }

    pub async fn run_status(&self, id: &str) -> Result<Value, ApiError> {
        match self {
            Self::Http(api) => api.run_status(id).await,
            Self::Ssh(_) => Err(ApiError::NotFound),
        }
    }

    pub async fn answer_approval(&self, id: &str, answer: &ApprovalAnswer) -> Result<(), ApiError> {
        match self {
            Self::Http(api) => api.answer_approval(id, answer).await,
            Self::Ssh(_) => Err(ApiError::NotFound),
        }
    }

    pub async fn stop(&self, id: &str) -> Result<(), ApiError> {
        match self {
            Self::Http(api) => api.stop(id).await,
            Self::Ssh(ssh) => ssh.stop(id).await,
        }
    }
}

/// A connection to one host.
#[derive(Clone)]
pub struct HttpApi {
    client: Client,
    stream_client: Client,
    base: Url,
    key: String,
}

/// Keys never reach logs through a derived `Debug`.
impl fmt::Debug for HttpApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HermesApi")
            .field("base", &self.base.as_str())
            .finish_non_exhaustive()
    }
}

/// Checks a host address: `http` or `https`, nothing but a host, port and
/// path. Remote hosts are reached over a private network such as a tailnet,
/// so plain `http` is allowed.
pub fn validate_base_url(value: &str) -> anyhow::Result<Url> {
    let trimmed = value.trim();
    let url = Url::parse(trimmed)
        .map_err(|_| anyhow::anyhow!("Enter the host's address, e.g. http://100.64.0.2:8642"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        anyhow::bail!(
            "The host's address must be http:// or https:// with no user, query or fragment"
        );
    }
    Ok(url)
}

impl HttpApi {
    /// `stale_stream`: the event stream counts as dropped when no byte
    /// arrives for this long (the host sends a keepalive every 30 s).
    pub fn new(base_url: &str, key: &str, stale_stream: Duration) -> anyhow::Result<Self> {
        let mut base = validate_base_url(base_url)?;
        if !base.path().ends_with('/') {
            base.set_path(&format!("{}/", base.path()));
        }
        let builder = || Client::builder().redirect(reqwest::redirect::Policy::none());
        Ok(Self {
            client: builder().timeout(REQUEST_TIMEOUT).build()?,
            stream_client: builder()
                .connect_timeout(REQUEST_TIMEOUT)
                .read_timeout(stale_stream)
                .build()?,
            base,
            key: key.to_string(),
        })
    }

    fn url(&self, path: &str) -> Url {
        self.base
            .join(path.trim_start_matches('/'))
            .expect("API paths are relative")
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<reqwest::Response, ApiError> {
        let mut request = self.client.request(method, self.url(path));
        if let Some(body) = body {
            request = request.json(&body);
        }
        self.execute(request).await
    }

    /// Sends an authorized request and maps the host's refusals.
    async fn execute(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, ApiError> {
        let response = request
            .bearer_auth(&self.key)
            .send()
            .await
            .map_err(|error| ApiError::Unreachable(without_url(&error)))?;
        match response.status() {
            status if status.is_success() => Ok(response),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(ApiError::Unauthorized),
            StatusCode::NOT_FOUND => Err(ApiError::NotFound),
            StatusCode::TOO_MANY_REQUESTS => Err(ApiError::Busy),
            status => {
                let body = response.text().await.unwrap_or_default();
                Err(ApiError::Status(status, error_message(&body)))
            }
        }
    }

    async fn json(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, ApiError> {
        self.send(method, path, body)
            .await?
            .json()
            .await
            .map_err(|error| ApiError::Unreachable(without_url(&error)))
    }

    /// Whether the host answers with the runs API and accepts the key. A
    /// Hermes older than 0.23, which has no durable run idempotency, needs an
    /// update: it neither resumes streams nor keeps a session's conversation.
    pub async fn probe(&self) -> RemoteHostStatus {
        match self.json(Method::GET, "v1/capabilities", None).await {
            Ok(capabilities) => {
                let features = &capabilities["features"];
                let feature = |name: &str| features[name].as_bool() == Some(true);
                if !(feature("run_submission") && feature("run_events_sse")) {
                    RemoteHostStatus::Offline
                } else if features["runs_idempotency"]["supported"].as_bool() != Some(true) {
                    RemoteHostStatus::NeedsUpdate
                } else {
                    RemoteHostStatus::Connected
                }
            }
            Err(ApiError::Unauthorized) => RemoteHostStatus::NeedsAuth,
            Err(_) => RemoteHostStatus::Offline,
        }
    }

    /// Starts a run and returns the host's id for it. The host starts one
    /// run per `idempotency_key`, so a start that is sent again (its answer
    /// was lost) returns the same run.
    pub async fn start_run(
        &self,
        run: &StartRun,
        idempotency_key: &str,
    ) -> Result<String, ApiError> {
        let body = serde_json::to_value(run).expect("a run serializes");
        let request = self
            .client
            .post(self.url("v1/runs"))
            .header("Idempotency-Key", idempotency_key)
            .json(&body);
        let started: Value = self
            .execute(request)
            .await?
            .json()
            .await
            .map_err(|error| ApiError::Unreachable(without_url(&error)))?;
        started["run_id"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| ApiError::Status(StatusCode::OK, "no run id in the answer".into()))
    }

    /// The run's events after `last_event_id` (from the start when `None`).
    /// The stream ends when the host closes it, the connection drops, or it
    /// goes stale. `NotFound` once the host has dropped the run's events.
    pub async fn events(
        &self,
        run_id: &str,
        last_event_id: Option<&str>,
    ) -> Result<BoxStream<'static, Result<StreamEvent, ApiError>>, ApiError> {
        let mut request = self
            .stream_client
            .get(self.url(&format!("v1/runs/{run_id}/events")));
        if let Some(id) = last_event_id {
            request = request.header("Last-Event-ID", id);
        }
        let response = self.execute(request).await?;
        let bytes = response.bytes_stream();
        Ok(futures::stream::unfold(
            (
                bytes,
                SseDecoder::default(),
                Vec::<StreamEvent>::new().into_iter(),
            ),
            |(mut bytes, mut decoder, mut ready)| async move {
                loop {
                    if let Some(event) = ready.next() {
                        return Some((Ok(event), (bytes, decoder, ready)));
                    }
                    match bytes.next().await {
                        Some(Ok(chunk)) => ready = decoder.feed(&chunk).into_iter(),
                        Some(Err(error)) => {
                            let error = ApiError::Unreachable(without_url(&error));
                            return Some((Err(error), (bytes, decoder, ready)));
                        }
                        None => return None,
                    }
                }
            },
        )
        .boxed())
    }

    /// The run's status record (`GET /v1/runs/{id}`).
    pub async fn run_status(&self, run_id: &str) -> Result<Value, ApiError> {
        self.json(Method::GET, &format!("v1/runs/{run_id}"), None)
            .await
    }

    pub async fn answer_approval(
        &self,
        run_id: &str,
        answer: &ApprovalAnswer,
    ) -> Result<(), ApiError> {
        self.json(
            Method::POST,
            &format!("v1/runs/{run_id}/approval"),
            Some(serde_json::to_value(answer).expect("an answer serializes")),
        )
        .await
        .map(|_| ())
    }

    pub async fn stop(&self, run_id: &str) -> Result<(), ApiError> {
        self.json(
            Method::POST,
            &format!("v1/runs/{run_id}/stop"),
            Some(json!({})),
        )
        .await
        .map(|_| ())
    }
}

/// A transport error without the request URL, which may carry the address.
fn without_url(error: &reqwest::Error) -> String {
    let error = error.to_string();
    error
        .split_once(" for url (")
        .map(|(head, _)| head.to_string())
        .unwrap_or(error)
}

/// The message of an OpenAI-style error body, else the body's start.
fn error_message(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| value["error"]["message"].as_str().map(str::to_string))
        .unwrap_or_else(|| body.chars().take(300).collect())
}

/// Splits a server-sent event stream into events: the `data` lines and the
/// `id` of each. Comment lines (the host's `: keepalive`) and other fields
/// are skipped.
#[derive(Default)]
pub(crate) struct SseDecoder {
    pending: Vec<u8>,
    data: Vec<String>,
    id: Option<String>,
}

impl SseDecoder {
    pub(crate) fn feed(&mut self, chunk: &[u8]) -> Vec<StreamEvent> {
        self.pending.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\n', '\r']);
            let field = |name: &str| {
                line.strip_prefix(name)
                    .map(|value| value.strip_prefix(' ').unwrap_or(value).to_string())
            };
            if line.is_empty() {
                let id = self.id.take();
                if !self.data.is_empty() {
                    events.push(StreamEvent {
                        id,
                        data: self.data.join("\n"),
                    });
                    self.data.clear();
                }
            } else if let Some(value) = field("data:") {
                self.data.push(value);
            } else if let Some(value) = field("id:") {
                self.id = Some(value);
            }
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_split_across_chunks_and_keepalives_skipped() {
        let mut decoder = SseDecoder::default();
        assert!(decoder
            .feed(b": keepalive\n\nid: 0\ndata: {\"event\":")
            .is_empty());
        assert_eq!(
            decoder.feed(b"\"message.delta\"}\r\n\r\ndata: a\ndata: b\n\n: stream closed\n\n"),
            vec![
                StreamEvent {
                    id: Some("0".into()),
                    data: r#"{"event":"message.delta"}"#.into()
                },
                StreamEvent {
                    id: None,
                    data: "a\nb".into()
                },
            ]
        );
    }

    #[test]
    fn an_approval_answer_names_its_request_when_the_request_named_itself() {
        let named = ApprovalAnswer {
            choice: ApprovalChoice::Once,
            request_id: Some("p1".into()),
            execution_generation: Some(3),
        };
        assert_eq!(
            serde_json::to_value(&named).unwrap(),
            json!({"choice": "once", "request_id": "p1", "execution_generation": 3})
        );
        let bare = ApprovalAnswer {
            choice: ApprovalChoice::Deny,
            request_id: None,
            execution_generation: None,
        };
        assert_eq!(
            serde_json::to_value(&bare).unwrap(),
            json!({"choice": "deny"})
        );
    }

    #[test]
    fn addresses_must_be_plain_http_or_https() {
        assert!(validate_base_url("http://100.64.0.2:8642").is_ok());
        assert!(validate_base_url(" https://host.tailnet.ts.net/hermes ").is_ok());
        for bad in [
            "ftp://host",
            "host:8642",
            "http://user:pw@host",
            "http://host/?x=1",
            "http://host/#a",
            "",
        ] {
            assert!(validate_base_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_base_path_is_kept() {
        let api = HermesApi::new("http://h:1/hermes", "sk-secret", Duration::from_secs(1)).unwrap();
        let HermesApi::Http(api) = api else {
            unreachable!()
        };
        assert_eq!(api.url("v1/runs").as_str(), "http://h:1/hermes/v1/runs");
        assert!(!format!("{api:?}").contains("sk-secret"));
    }

    #[test]
    fn transient_errors_are_retried_and_others_are_not() {
        assert!(ApiError::Unreachable("x".into()).is_transient());
        assert!(ApiError::Status(StatusCode::BAD_GATEWAY, String::new()).is_transient());
        assert!(!ApiError::Unauthorized.is_transient());
        assert!(!ApiError::NotFound.is_transient());
        assert_eq!(
            error_message(r#"{"error":{"message":"Run not found: run_1","code":"run_not_found"}}"#),
            "Run not found: run_1"
        );
    }
}
