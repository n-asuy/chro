//! Device-router only. The desktop operator opts all paired phones into one
//! HTTP origin for this server process. Never derive the authority from a URL
//! supplied by a phone or by the page it is displaying.
use std::time::Duration;

use axum::{
    extract::{Extension, Query},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use reqwest::{redirect::Policy, Client, Url};
use serde::Deserialize;

use crate::operator::DeviceAdmission;

const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PreviewQuery {
    port: Option<u16>,
    target: Option<String>,
}

fn selected_port(value: &str) -> Option<u16> {
    let port = value.parse::<u16>().ok()?;
    (port >= 1024 && value == port.to_string()).then_some(port)
}

pub(super) async fn preview(
    Extension(_device): Extension<DeviceAdmission>,
    Query(query): Query<PreviewQuery>,
) -> Result<Response, StatusCode> {
    let selected = std::env::var("CHRO_MOBILE_PREVIEW_PORT")
        .ok()
        .and_then(|value| selected_port(&value));
    match (query.port, query.target) {
        (None, None) => Ok(Json(serde_json::json!({"port": selected})).into_response()),
        (Some(port), Some(target)) => fetch(selected, port, &target).await,
        _ => Err(StatusCode::BAD_REQUEST),
    }
}

fn destination(selected: Option<u16>, port: u16, target: &str) -> Result<Url, StatusCode> {
    if selected != Some(port) {
        return Err(StatusCode::FORBIDDEN);
    }
    if target.len() > 8192
        || !target.starts_with('/')
        || target.starts_with("//")
        || target.contains(['\\', '#'])
        || target.chars().any(char::is_control)
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let url = Url::parse(&format!("http://127.0.0.1:{port}{target}"))
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    // Dot segment removal can expose a second leading slash.
    if url.path().starts_with("//") {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(url)
}

async fn fetch(selected: Option<u16>, port: u16, target: &str) -> Result<Response, StatusCode> {
    let url = destination(selected, port, target)?;
    let failure = StatusCode::BAD_GATEWAY;
    let mut upstream = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| failure)?
        .get(url)
        .header(header::ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(|_| failure)?;
    if upstream.status() != StatusCode::OK {
        return Err(failure);
    }
    let mime = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .cloned()
        .ok_or(failure)?;
    let mut bytes = Vec::new();
    while let Some(chunk) = upstream.chunk().await.map_err(|_| failure)? {
        if chunk.len() > MAX_BYTES - bytes.len() {
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(([(header::CONTENT_TYPE, mime)], bytes).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_explicit_desktop_origin_is_reachable() {
        for value in ["", "0", "80", "65536", "3000,5173", "+3000", "host:3000"] {
            assert_eq!(selected_port(value), None);
        }
        let port = selected_port("5173");
        assert!(destination(None, 5173, "/").is_err());
        assert!(destination(port, 3000, "/").is_err());
        for target in [
            "http://host",
            "//host",
            "/a/..//host",
            "/\\host",
            "/#frag",
            "/\r\nHost: other",
        ] {
            assert!(destination(port, 5173, target).is_err());
        }
        assert_eq!(
            destination(port, 5173, "/src/a.js?v=1&b=2")
                .unwrap()
                .as_str(),
            "http://127.0.0.1:5173/src/a.js?v=1&b=2"
        );
    }

    #[tokio::test]
    async fn serves_assets_without_cookies_and_never_follows_redirects() {
        use axum::{response::Redirect, routing::get, Router};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let router = Router::new()
            .route("/", get(|| async { Redirect::temporary("/asset") }))
            .route(
                "/asset",
                get(|| async { ([(header::SET_COOKIE, "secret=value")], "asset") }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let response = fetch(Some(port), port, "/asset").await.unwrap();
        assert!(!response.headers().contains_key(header::SET_COOKIE));
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 10)
                .await
                .unwrap(),
            "asset"
        );
        assert!(matches!(
            fetch(Some(port), port, "/").await,
            Err(StatusCode::BAD_GATEWAY)
        ));
        server.abort();
    }
}
