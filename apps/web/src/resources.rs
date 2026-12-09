//! GPUI's HTTP client in the web client: the browser's `fetch`, with shared
//! UI's backend resource origin mapped to the page's own.
//!
//! Shared UI hands GPUI's resource loaders (image elements it does not own)
//! URLs on [`BACKEND_RESOURCE_ORIGIN`]. The page's server is the backend, so
//! those URLs become same-origin paths that carry the session cookie; every
//! other URL goes out as given, without credentials of this origin.

use gpui_http_client::http::Uri;
use gpui_http_client::{AsyncBody, HttpClient, Request, Response, Url};
use gpui_web::FetchHttpClient;
use ui_core::host::BACKEND_RESOURCE_ORIGIN;

pub struct BackendResources {
    fetch: FetchHttpClient,
    page_origin: String,
}

impl BackendResources {
    /// `fetch` sends the requests; `page_origin` is the page's origin, such
    /// as `http://127.0.0.1:4310`.
    pub fn new(fetch: FetchHttpClient, page_origin: String) -> Self {
        Self { fetch, page_origin }
    }
}

/// `url` with the backend resource origin replaced by `page_origin`.
pub(crate) fn resolve(url: &str, page_origin: &str) -> String {
    match url.strip_prefix(BACKEND_RESOURCE_ORIGIN) {
        Some(path) if path.is_empty() || path.starts_with('/') => format!("{page_origin}{path}"),
        _ => url.to_owned(),
    }
}

impl HttpClient for BackendResources {
    fn user_agent(&self) -> Option<&gpui_http_client::http::HeaderValue> {
        self.fetch.user_agent()
    }

    fn proxy(&self) -> Option<&Url> {
        None
    }

    fn send(
        &self,
        request: Request<AsyncBody>,
    ) -> futures::future::BoxFuture<'static, anyhow::Result<Response<AsyncBody>>> {
        let (mut parts, body) = request.into_parts();
        let resolved = resolve(&parts.uri.to_string(), &self.page_origin);
        match resolved.parse::<Uri>() {
            Ok(uri) => parts.uri = uri,
            Err(error) => {
                return Box::pin(futures::future::ready(Err(anyhow::anyhow!(
                    "invalid resource URL {resolved}: {error}"
                ))));
            }
        }
        self.fetch.send(Request::from_parts(parts, body))
    }
}

#[cfg(test)]
mod tests {
    use wasm_bindgen_test::wasm_bindgen_test;

    use super::resolve;

    #[wasm_bindgen_test]
    fn backend_resources_resolve_to_the_page_origin() {
        let origin = "http://127.0.0.1:4310";
        assert_eq!(
            resolve(
                "http://backend.invalid/rpc/projects/p/asset/a.png?x=1",
                origin
            ),
            "http://127.0.0.1:4310/rpc/projects/p/asset/a.png?x=1"
        );
        assert_eq!(
            resolve("https://example.com/a.png", origin),
            "https://example.com/a.png"
        );
        // Only the origin itself, never a longer host that starts with it.
        assert_eq!(
            resolve("http://backend.invalid.example.com/a.png", origin),
            "http://backend.invalid.example.com/a.png"
        );
    }
}
