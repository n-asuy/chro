//! The phone's view of one desktop's API. Every domain's service is built on
//! `Client`, which runs link work on the tokio runtime and hands results to
//! whatever executor awaits them (GPUI's, in the app).
pub mod automations;
pub mod checkout;
pub mod cloud;
pub mod composer;
pub mod connection;
pub mod conversation;
pub mod diff;
pub mod editor;
pub mod files;
pub mod flags;
pub mod gallery;
pub mod localhost;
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
use backend_protocol::StreamFrame;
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
        run_on(&self.runtime, future)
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

    /// A router call (`RawRequest::route` over `mobile_link::routes`) whose 2xx
    /// answer is a JSON body of type `T`; any other answer is an `ApiError`
    /// carrying the status and the server's message.
    pub fn json<T: DeserializeOwned + Send + 'static>(
        &self,
        request: RawRequest,
    ) -> impl Future<Output = Result<T, ApiError>> + 'static {
        let response = self.send(request);
        async move { decode_json(response.await?) }
    }

    /// An image upload to an upload route (`routes::IMAGES_UPLOAD`).
    pub fn upload(
        &self,
        request: RawRequest,
        file_name: &str,
        content_type: &str,
        data: Vec<u8>,
    ) -> impl Future<Output = Result<RawResponse, ApiError>> + 'static {
        let link = self.link.clone();
        let (file_name, content_type) = (file_name.to_owned(), content_type.to_owned());
        self.run(async move {
            link.upload(&request, &file_name, &content_type, &data, None)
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
        let mut request = RawRequest::operator(method(route.method), route.path(params));
        for (key, value) in query {
            request = request.query(*key, *value);
        }
        if route.is_mutating() {
            request = match body {
                Some(body) => request.body(body),
                None => request.body(&serde_json::Map::new()),
            }
            .request_id(uuid::Uuid::new_v4().to_string());
        }
        let response = self.send(request);
        async move { envelope_result(response.await?) }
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

/// Starts `future` on `runtime` at once; its value may be awaited on any
/// executor. A panic in it goes on in the caller. Only the runtime's shutdown
/// cancels it, when the app or a test is being torn down: the caller then
/// waits, to be dropped with the rest, instead of failing.
pub(crate) fn run_on<T: Send + 'static>(
    runtime: &tokio::runtime::Handle,
    future: impl Future<Output = T> + Send + 'static,
) -> impl Future<Output = T> + 'static {
    let task = runtime.spawn(future);
    async move {
        match task.await {
            Ok(value) => value,
            Err(error) => match error.try_into_panic() {
                Ok(panic) => std::panic::resume_unwind(panic),
                Err(_cancelled) => std::future::pending().await,
            },
        }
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

/// One message of a `/streams/*` or `/rpc/*` stream, decoded as the desktop
/// decodes it.
pub fn stream_frame(message: Value) -> StreamFrame {
    StreamFrame::from_value(message)
}

/// A 2xx JSON answer as `T`; anything else as the error it reports.
pub fn decode_json<T: DeserializeOwned>(response: RawResponse) -> Result<T, ApiError> {
    match response {
        RawResponse::Json { status, body } if (200..300).contains(&status) => {
            serde_json::from_value(body).map_err(|e| {
                ApiError::new(ErrorCode::Internal, format!("unexpected response: {e}"))
            })
        }
        RawResponse::Binary {
            status,
            content_type,
            ..
        } if (200..300).contains(&status) => Err(ApiError::new(
            ErrorCode::Internal,
            format!("HTTP {status} answered {content_type} instead of JSON"),
        )),
        response => Err(checkout::refusal(&response)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mobile_link::client::testing::{default_answer, ok, FakeDesk};
    use mobile_link::routes;
    use serde_json::json;

    async fn client(desk: &FakeDesk) -> Client {
        let link = desk.link(&desk.offer().device_token);
        link.start();
        Client::new(link, tokio::runtime::Handle::current())
    }

    #[test]
    fn work_cut_off_by_the_runtimes_shutdown_never_settles_and_a_panic_goes_on() {
        use futures::FutureExt;
        use std::panic::{catch_unwind, AssertUnwindSafe};
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .build()
            .unwrap();
        let done = run_on(runtime.handle(), async { 7 });
        assert_eq!(futures::executor::block_on(done), 7);

        let failing = run_on::<()>(runtime.handle(), async { panic!("broken") });
        let panic = catch_unwind(AssertUnwindSafe(|| futures::executor::block_on(failing)))
            .expect_err("the panic reaches the caller");
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"broken"));

        let cut_off = run_on(runtime.handle(), std::future::pending::<()>());
        drop(runtime);
        assert_eq!(cut_off.now_or_never(), None);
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
            ("request", Some("/rpc/projects/missing")) => vec![ok(
                &r.id,
                json!({"status": 404, "contentType": "text/plain", "text": "Project not found"}),
            )],
            _ => default_answer(r),
        });
        let client = client(&desk).await;
        let projects: Value = client
            .json(RawRequest::route(&routes::PROJECTS, &[]))
            .await
            .unwrap();
        assert_eq!(projects["projects"][0]["id"], "p1");
        let missing = client
            .json::<Value>(RawRequest::route(&routes::PROJECT, &["missing"]))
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
