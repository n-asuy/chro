//! The phone's view of one desktop's API. Every domain's service is built on
//! `Client`, which runs link work on the tokio runtime and hands results to
//! whatever executor awaits them (GPUI's, in the app).
pub mod automations;
pub mod checkout;
pub mod cloud;
pub mod composer;
pub mod conversation;
pub mod diff;
pub mod editor;
pub mod files;
pub mod flags;
pub mod gallery;
pub mod model;
pub mod onboarding;
pub mod pairing;
pub mod preview;
pub mod projects;
pub mod prose;
pub mod sessions;
pub mod settings;
pub mod skills;
pub mod source_control;
pub mod system;
pub mod ui_state;

use crate::api::{envelope_result, ApiError};
use mobile_link::client::{Link, RawRequest, RawResponse, Subscription};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use server_contract::operator::{routes::Route, ErrorCode};
use std::future::Future;
use std::time::Duration;

/// A desktop's API over its link.
#[derive(Clone)]
pub struct Client {
    link: Link,
    runtime: tokio::runtime::Handle,
}

impl Client {
    pub fn new(link: Link, runtime: tokio::runtime::Handle) -> Self {
        Self { link, runtime }
    }

    pub fn link(&self) -> &Link {
        &self.link
    }

    /// The runtime link work runs on, for a service's long-lived feed or a model's timers.
    pub fn runtime(&self) -> &tokio::runtime::Handle {
        &self.runtime
    }

    /// Runs `future` on the runtime; the returned future may be awaited anywhere.
    fn run<T: Send + 'static>(
        &self,
        future: impl Future<Output = T> + Send + 'static,
    ) -> impl Future<Output = T> + 'static {
        let task = self.runtime.spawn(future);
        async move { task.await.expect("link tasks do not panic") }
    }

    /// One device RPC (`status.get`, `pairing.exchangeTicket`, ...).
    pub fn request(
        &self,
        method: &str,
        params: Value,
    ) -> impl Future<Output = Result<Value, ApiError>> + 'static {
        let link = self.link.clone();
        let method = method.to_owned();
        self.run(async move {
            link.request(&method, params, None)
                .await
                .map_err(ApiError::from)
        })
    }

    /// One router call; HTTP statuses are in the response.
    pub fn send(
        &self,
        request: RawRequest,
    ) -> impl Future<Output = Result<RawResponse, ApiError>> + 'static {
        self.send_within(request, None)
    }

    pub fn send_within(
        &self,
        request: RawRequest,
        timeout: Option<Duration>,
    ) -> impl Future<Output = Result<RawResponse, ApiError>> + 'static {
        let link = self.link.clone();
        self.run(async move { link.send(&request, timeout).await.map_err(ApiError::from) })
    }

    /// A `/rpc/*` call whose 2xx answer is a JSON body of type `T`; any other
    /// answer is an `ApiError` carrying the status and the server's message.
    pub fn json<T: DeserializeOwned + Send + 'static>(
        &self,
        request: RawRequest,
    ) -> impl Future<Output = Result<T, ApiError>> + 'static {
        let response = self.send(request);
        async move { decode_json(response.await?) }
    }

    /// An image upload (`/rpc/images/upload` and the task and run variants).
    pub fn upload(
        &self,
        path: &str,
        file_name: &str,
        content_type: &str,
        data: Vec<u8>,
    ) -> impl Future<Output = Result<RawResponse, ApiError>> + 'static {
        let link = self.link.clone();
        let (path, file_name, content_type) = (
            path.to_owned(),
            file_name.to_owned(),
            content_type.to_owned(),
        );
        self.run(async move {
            link.upload(&path, &file_name, &content_type, &data, None)
                .await
                .map_err(ApiError::from)
        })
    }

    /// One operator API (`/v1`) route. A mutating call carries a request id and
    /// a JSON body (`{}` when there is none), so repeating it is safe.
    pub fn route<Req: Serialize, Res: DeserializeOwned + Send + 'static>(
        &self,
        route: &Route<Req, Res>,
        params: &[&str],
        query: &[(&str, &str)],
        body: Option<&Req>,
    ) -> impl Future<Output = Result<Res, ApiError>> + 'static {
        let mut request = RawRequest::new(method(route.method), route.path(params));
        for (key, value) in query {
            request = request.query(*key, *value);
        }
        let encoded = if route.is_mutating() {
            let body = body
                .map(serde_json::to_value)
                .transpose()
                .map(|b| b.unwrap_or_else(|| Value::Object(Default::default())));
            Some(body)
        } else {
            None
        };
        let response = match encoded {
            Some(Err(error)) => {
                let message = error.to_string();
                return futures::future::Either::Left(async move {
                    Err(ApiError::new(ErrorCode::InvalidRequest, message))
                });
            }
            Some(Ok(body)) => self.send(
                request
                    .body(body)
                    .request_id(uuid::Uuid::new_v4().to_string()),
            ),
            None => self.send(request),
        };
        futures::future::Either::Right(async move { envelope_result(response.await?) })
    }

    /// A desktop stream (`/streams/...`), kept across reconnects.
    pub fn subscribe(
        &self,
        stream: &str,
        params: impl Fn() -> Value + Send + Sync + 'static,
    ) -> Subscription {
        self.link.subscribe(stream, params)
    }
}

fn method(method: server_contract::operator::routes::Method) -> mobile_link::client::HttpMethod {
    use mobile_link::client::HttpMethod;
    use server_contract::operator::routes::Method;
    match method {
        Method::Get => HttpMethod::Get,
        Method::Post => HttpMethod::Post,
        Method::Patch => HttpMethod::Patch,
        Method::Delete => HttpMethod::Delete,
    }
}

/// A 2xx JSON answer as `T`; anything else as the error it reports.
pub fn decode_json<T: DeserializeOwned>(response: RawResponse) -> Result<T, ApiError> {
    match response {
        RawResponse::Json { status, body } if (200..300).contains(&status) => {
            serde_json::from_value(body).map_err(|e| {
                ApiError::new(ErrorCode::Internal, format!("unexpected response: {e}"))
            })
        }
        RawResponse::Json { status, body } => Err(ApiError::new(
            status_code(status),
            body.get("message")
                .or_else(|| body.get("error"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("HTTP {status}")),
        )),
        RawResponse::Text { status, text, .. } => Err(ApiError::new(status_code(status), text)),
        RawResponse::Binary {
            status,
            content_type,
            ..
        } => Err(ApiError::new(
            ErrorCode::Internal,
            format!("HTTP {status} answered {content_type} instead of JSON"),
        )),
    }
}

fn status_code(status: u16) -> ErrorCode {
    match status {
        400 | 422 => ErrorCode::InvalidRequest,
        401 | 403 => ErrorCode::Unauthorized,
        404 => ErrorCode::NotFound,
        408 => ErrorCode::Timeout,
        409 => ErrorCode::GitConflict,
        _ => ErrorCode::Internal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mobile_link::client::testing::{default_answer, ok, FakeDesk};
    use serde_json::json;

    async fn client(desk: &FakeDesk) -> Client {
        let link = desk.link(&desk.offer().device_token);
        link.start();
        Client::new(link, tokio::runtime::Handle::current())
    }

    #[tokio::test(start_paused = true)]
    async fn json_answers_decode_and_errors_carry_the_server_message() {
        let desk = FakeDesk::new();
        desk.answer(|r| match (r.method.as_str(), r.params["path"].as_str()) {
            ("request", Some("/rpc/projects")) => {
                vec![ok(
                    &r.id,
                    json!({"status": 200, "body": {"projects": [{"id": "p1"}]}}),
                )]
            }
            ("request", Some("/rpc/missing")) => vec![ok(
                &r.id,
                json!({"status": 404, "contentType": "text/plain", "text": "Project not found"}),
            )],
            _ => default_answer(r),
        });
        let client = client(&desk).await;
        let projects: Value = client.json(RawRequest::get("/rpc/projects")).await.unwrap();
        assert_eq!(projects["projects"][0]["id"], "p1");
        let missing = client
            .json::<Value>(RawRequest::get("/rpc/missing"))
            .await
            .unwrap_err();
        assert!(missing.is(ErrorCode::NotFound));
        assert_eq!(missing.message, "Project not found");
        client.link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn operator_routes_send_a_request_id_and_unwrap_the_envelope() {
        use server_contract::operator::routes::{SESSION_CANCEL, STATUS};
        let desk = FakeDesk::new();
        desk.answer(|r| match r.params["path"].as_str() {
            Some("/v1/status") => vec![ok(
                &r.id,
                json!({"status": 200, "body": {"ok": false, "error": {"code": "runtime_stale", "message": "stale"}, "meta": {"runtime_id": null, "contract_rev": "x"}}}),
            )],
            Some(path) if path.ends_with("/cancel") => vec![ok(
                &r.id,
                json!({"status": 404, "body": {"ok": false, "error": {"code": "not_found", "message": "no session"}, "meta": {"runtime_id": null, "contract_rev": "x"}}}),
            )],
            _ => default_answer(r),
        });
        let client = client(&desk).await;
        let stale = client.route(&STATUS, &[], &[], None).await.unwrap_err();
        assert!(stale.is(ErrorCode::RuntimeStale));
        let cancel = client
            .route(&SESSION_CANCEL, &["s 1"], &[], None)
            .await
            .unwrap_err();
        assert!(cancel.is(ErrorCode::NotFound));
        let sent = desk.received("request");
        assert_eq!(sent[0].params["method"], "GET");
        assert!(sent[0].params.get("requestId").is_none());
        assert_eq!(sent[1].params["method"], "POST");
        assert_eq!(sent[1].params["path"], "/v1/sessions/s%201/cancel");
        assert_eq!(sent[1].params["body"], json!({}));
        assert!(sent[1].params["requestId"]
            .as_str()
            .is_some_and(|id| id.len() == 36));
        client.link().stop();
    }
}
