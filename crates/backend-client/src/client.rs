//! Native construction of the shared typed backend API.
//! No endpoint catalogue lives in this crate.
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use backend_api::HttpAdapter;
use ui_core::host::{HostError, Request, Transport};

pub use backend_api::backend::READ_TIMEOUT as SIDECAR_READ_TIMEOUT;
pub use backend_api::backend::{session_response_detail, GIT_OPERATION_TIMEOUT};
pub use backend_protocol::client::{
    scoped_asset_file_url, scoped_binary_file_url, scoped_editor_asset_file_url,
    workspace_asset_file_url, workspace_binary_file_url, GitScope, PathProbeScope, RawHttpBody,
    RawHttpResponse, WorkspaceScope,
};

pub type BackendClient = backend_api::Backend<NativeHttp>;

/// Send-capable native HTTP adapter. WebSocket I/O uses the native host adapter.
#[derive(Clone, Debug)]
pub struct NativeHttp {
    base_url: String,
    authorization: Option<String>,
    http: reqwest::Client,
}

pub fn native_client(base_url: impl Into<String>) -> BackendClient {
    let base_url = base_url.into();
    let token = crate::auth::token_for_url(&base_url);
    with_token(base_url, token)
}

pub fn native_client_with_bearer(
    base_url: impl Into<String>,
    token: impl Into<Arc<str>>,
) -> BackendClient {
    with_token(base_url.into(), Some(token.into()))
}

pub(crate) fn without_auth(base_url: impl Into<String>) -> BackendClient {
    with_token(base_url.into(), None)
}

fn with_token(base_url: String, token: Option<Arc<str>>) -> BackendClient {
    backend_api::Backend::from_adapter(NativeHttp {
        base_url,
        authorization: token.map(|token| format!("Bearer {token}")),
        http: reqwest::Client::builder()
            .pool_max_idle_per_host(8)
            .build()
            .expect("HTTP client"),
    })
}

impl NativeHttp {
    pub fn base_url(&self) -> &str {
        &self.base_url
    }
}

impl HttpAdapter for NativeHttp {
    type ResponseFuture = Pin<Box<dyn Future<Output = Result<RawHttpResponse, HostError>> + Send>>;
    fn request(&self, request: Request, timeout: Duration) -> Self::ResponseFuture {
        let http = self.http.clone();
        let base = self.base_url.clone();
        let authorization = self.authorization.clone();
        Box::pin(async move {
            ui_core::host::validate_path_and_query(&request.path_and_query)?;
            let mut call = http
                .request(
                    crate::transport::reqwest_method(request.method),
                    format!("{base}{}", request.path_and_query),
                )
                .timeout(timeout);
            if let Some(auth) = authorization {
                call = call.header(reqwest::header::AUTHORIZATION, auth);
            }
            if let Some(content_type) = request.content_type {
                call = call.header(reqwest::header::CONTENT_TYPE, content_type);
            }
            if !request.body.is_empty() {
                call = call.body(request.body);
            }
            let response = call
                .send()
                .await
                .map_err(|error| HostError::Io(error.to_string()))?;
            let status = response.status().as_u16();
            let headers = response
                .headers()
                .iter()
                .map(|(key, value)| (key.as_str().to_owned(), value.as_bytes().to_vec()))
                .collect();
            let body = response
                .bytes()
                .await
                .map_err(|error| HostError::Io(error.to_string()))?
                .to_vec();
            crate::traffic::record_response(&request.path_and_query, body.len());
            Ok(RawHttpResponse {
                status,
                headers,
                body,
            })
        })
    }
    fn feed_transport(&self) -> Rc<dyn Transport> {
        Rc::new(crate::transport::HttpTransport::with_endpoints(
            self.base_url.clone(),
            self.authorization.as_deref(),
            "",
        ))
    }
}
