//! HTTP adapter used by GPUI's resource/image cache.
//!
//! `Application::new` intentionally ships with a null client. Chro renders
//! project/run binary assets through the pinned server's loopback URLs and may
//! also render explicit HTTPS images from Markdown, so the application must
//! install a real client before opening its first window.

use std::sync::Arc;

use futures::{future::BoxFuture, AsyncReadExt as _, FutureExt as _};
use gpui_http_client::{AsyncBody, HttpClient, Request, Response, Url};

/// The ready backend's origin, `None` while the backend is not ready.
pub type BackendOrigin = Box<dyn Fn() -> Option<String> + Send + Sync>;

pub struct GpuiHttpClient {
    backend_origin: Arc<BackendOrigin>,
    client: reqwest::Client,
    runtime: Arc<tokio::runtime::Runtime>,
    user_agent: gpui_http_client::http::HeaderValue,
}

/// `url` with the shared backend resource origin replaced by the supervised
/// backend's, or `None` for a backend resource while the backend is not
/// ready.
fn resolve(url: &str, backend_origin: Option<String>) -> Option<String> {
    match url.strip_prefix(ui_core::host::BACKEND_RESOURCE_ORIGIN) {
        Some(path) => {
            backend_origin.map(|origin| format!("{}{path}", origin.trim_end_matches('/')))
        }
        None => Some(url.to_owned()),
    }
}

impl GpuiHttpClient {
    /// `backend_origin` reports the supervised backend's origin.
    pub fn new(backend_origin: BackendOrigin) -> anyhow::Result<Self> {
        let user_agent = gpui_http_client::http::HeaderValue::from_static("chro-gpui/0.1");
        let client = reqwest::Client::builder()
            .user_agent(user_agent.to_str()?)
            .redirect(reqwest::redirect::Policy::limited(10))
            .build()?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("chro-gpui-http")
            .enable_all()
            .build()?;
        Ok(Self {
            backend_origin: Arc::new(backend_origin),
            client,
            runtime: Arc::new(runtime),
            user_agent,
        })
    }
}

impl HttpClient for GpuiHttpClient {
    fn user_agent(&self) -> Option<&gpui_http_client::http::HeaderValue> {
        Some(&self.user_agent)
    }

    fn send(
        &self,
        request: Request<AsyncBody>,
    ) -> BoxFuture<'static, anyhow::Result<Response<AsyncBody>>> {
        let client = self.client.clone();
        let runtime = self.runtime.handle().clone();
        let backend_origin = self.backend_origin.clone();
        async move {
            let (parts, mut body) = request.into_parts();
            let mut request_body = Vec::new();
            body.read_to_end(&mut request_body).await?;
            let request_url = resolve(&parts.uri.to_string(), backend_origin())
                .ok_or_else(|| anyhow::anyhow!("the backend is not ready"))?;
            let mut request = client
                .request(parts.method, &request_url)
                .headers(parts.headers)
                .body(request_body);
            if let Some(authorization) = backend_client::auth::authorization_for_url(&request_url) {
                request = request.header(reqwest::header::AUTHORIZATION, authorization);
            }
            let (status, headers, bytes) = runtime
                .spawn(async move {
                    let response = request.send().await?;
                    let status = response.status();
                    let headers = response.headers().clone();
                    let bytes = response.bytes().await?;
                    Ok::<_, reqwest::Error>((status, headers, bytes))
                })
                .await??;
            let mut response = Response::builder().status(status);
            for (name, value) in &headers {
                response = response.header(name, value);
            }
            Ok(response.body(AsyncBody::from(bytes.to_vec()))?)
        }
        .boxed()
    }

    fn proxy(&self) -> Option<&Url> {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;

    use futures::AsyncReadExt as _;
    use gpui_http_client::HttpClient as _;

    use super::GpuiHttpClient;

    #[test]
    fn gpui_resource_client_loads_loopback_binary_bytes() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 1024];
            let read = stream.read(&mut request).unwrap();
            assert!(String::from_utf8_lossy(&request[..read]).starts_with("GET /asset HTTP/1.1"));
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 4\r\nConnection: close\r\n\r\nPNG!",
                )
                .unwrap();
        });

        let client = GpuiHttpClient::new(Box::new(|| None)).unwrap();
        let request = gpui_http_client::Request::builder()
            .uri(format!("http://{address}/asset"))
            .body(gpui_http_client::AsyncBody::default())
            .unwrap();
        let mut response = futures::executor::block_on(client.send(request)).unwrap();
        assert_eq!(response.status(), gpui_http_client::StatusCode::OK);
        let mut bytes = Vec::new();
        futures::executor::block_on(response.body_mut().read_to_end(&mut bytes)).unwrap();
        assert_eq!(bytes, b"PNG!");
        server.join().unwrap();
    }

    #[test]
    fn backend_resources_resolve_against_the_supervised_backend() {
        let origin = ui_core::host::BACKEND_RESOURCE_ORIGIN;
        let ready = Some("http://127.0.0.1:4310".to_owned());
        assert_eq!(
            super::resolve(&format!("{origin}/rpc/files/a.png?x=1"), ready.clone()).as_deref(),
            Some("http://127.0.0.1:4310/rpc/files/a.png?x=1")
        );
        assert_eq!(
            super::resolve("https://example.com/a.png", ready).as_deref(),
            Some("https://example.com/a.png")
        );
        assert_eq!(super::resolve(&format!("{origin}/rpc/a"), None), None);
    }

    #[test]
    fn external_resource_requests_do_not_receive_sidecar_credentials() {
        assert_eq!(
            backend_client::auth::authorization_for_url("https://example.com/image.png"),
            None
        );
    }
}
