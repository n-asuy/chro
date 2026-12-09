//! Process-local registry for the bearer protecting the managed sidecar.
//!
//! Typed clients carry a token directly. GPUI's image/resource cache only
//! receives a URL, so it consults this exact-origin registry before sending a
//! loopback request. Tokens are never embedded in URLs, logs, or UI state.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};

static TOKENS: OnceLock<RwLock<HashMap<String, Arc<str>>>> = OnceLock::new();

fn tokens() -> &'static RwLock<HashMap<String, Arc<str>>> {
    TOKENS.get_or_init(|| RwLock::new(HashMap::new()))
}

fn origin(value: &str) -> Option<String> {
    reqwest::Url::parse(value)
        .ok()
        .map(|url| url.origin().ascii_serialization())
}

pub(crate) fn register(base_url: &str, token: Arc<str>) {
    if let Some(origin) = origin(base_url) {
        tokens()
            .write()
            .expect("sidecar auth registry")
            .insert(origin, token);
    }
}

pub(crate) fn unregister(base_url: &str, token: &str) {
    let Some(origin) = origin(base_url) else {
        return;
    };
    let mut tokens = tokens().write().expect("sidecar auth registry");
    if tokens
        .get(&origin)
        .is_some_and(|owned| owned.as_ref() == token)
    {
        tokens.remove(&origin);
    }
}

pub(crate) fn token_for_url(url: &str) -> Option<Arc<str>> {
    let origin = origin(url)?;
    tokens()
        .read()
        .expect("sidecar auth registry")
        .get(&origin)
        .cloned()
}

/// Authorization value for GPUI resource requests to the exact managed
/// sidecar origin. External Markdown images and every other host get `None`.
pub fn authorization_for_url(url: &str) -> Option<String> {
    token_for_url(url).map(|token| format!("Bearer {token}"))
}

pub(crate) fn websocket_request(
    url: &str,
    token: Option<&str>,
) -> anyhow::Result<tokio_tungstenite::tungstenite::http::Request<()>> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

    let mut request = url.into_client_request()?;
    if let Some(token) = token {
        let value = format!("Bearer {token}").parse()?;
        request.headers_mut().insert(
            tokio_tungstenite::tungstenite::http::header::AUTHORIZATION,
            value,
        );
    }
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_scoped_to_exact_scheme_host_and_port() {
        let token: Arc<str> = Arc::from("secret");
        register("http://127.0.0.1:4310", token.clone());

        assert_eq!(
            authorization_for_url("http://127.0.0.1:4310/rpc/file"),
            Some("Bearer secret".into())
        );
        assert_eq!(
            authorization_for_url("http://127.0.0.1:4311/rpc/file"),
            None
        );
        assert_eq!(authorization_for_url("https://example.com/image.png"), None);
        unregister("http://127.0.0.1:4310", &token);
        assert_eq!(authorization_for_url("http://127.0.0.1:4310/health"), None);
    }
}
