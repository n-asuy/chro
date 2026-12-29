//! Paired devices only. Legacy resource reads remain opt-in. Interactive
//! previews run in an isolated host browser and return JPEG pixels.
#[cfg(test)]
#[path = "localhost/tests.rs"]
mod contract_tests;
mod frames;
mod ports;
mod proxy;
mod session;

use crate::{operator::DeviceAdmission, AppState};
use axum::{
    extract::{Extension, Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use reqwest::{redirect::Policy, Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use session::Session;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;
use uuid::Uuid;

const MAX_BYTES: usize = 8 * 1024 * 1024;
const IDLE: Duration = Duration::from_secs(90);
const BAD: StatusCode = StatusCode::BAD_REQUEST;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PreviewQuery {
    port: Option<u16>,
    target: Option<String>,
    frame: Option<u8>,
    force: Option<u8>,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    #[default]
    Mobile,
    Desktop,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Viewport {
    #[serde(default)]
    view_mode: Mode,
    #[serde(default = "width")]
    viewport_width: u32,
    #[serde(default = "height")]
    viewport_height: u32,
}

fn width() -> u32 {
    390
}
fn height() -> u32 {
    720
}
fn root() -> String {
    "/".into()
}

impl Viewport {
    fn metrics(self) -> (u32, u32, f64, bool) {
        let (w, h) = (self.viewport_width, self.viewport_height);
        match self.view_mode {
            Mode::Mobile => (w.clamp(320, 1024), h.clamp(320, 1600), 2., true),
            Mode::Desktop => (
                1280,
                (1280 * u64::from(h) / u64::from(w.max(1))).clamp(720, 1600) as u32,
                1.25,
                false,
            ),
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(super) enum Action {
    Open {
        port: u16,
        #[serde(default = "root")]
        path: String,
        #[serde(flatten)]
        viewport: Viewport,
    },
    Navigate {
        input: String,
    },
    Back,
    Forward,
    Reload,
    ViewMode {
        #[serde(flatten)]
        viewport: Viewport,
    },
    Tap {
        nx: f64,
        ny: f64,
    },
    Wheel {
        nx: f64,
        ny: f64,
        dx: f64,
        dy: f64,
    },
    Type {
        text: String,
        #[serde(default)]
        submit: bool,
    },
    Key {
        key: String,
    },
    Close,
}

#[derive(Serialize)]
struct PreviewSessionState {
    port: u16,
    url: String,
    title: String,
    #[serde(flatten)]
    viewport: Viewport,
    can_go_back: bool,
    can_go_forward: bool,
    loading: bool,
    seq: u64,
    error: Option<String>,
}

fn selected_port(value: &str) -> Option<u16> {
    let port = value.parse::<u16>().ok()?;
    (port >= 1024 && value == port.to_string()).then_some(port)
}

// Check the original authority before URL normalization (integer IPv4,
// credentials, tabs and backslashes must never turn into an accepted URL).
fn navigation(current: u16, input: &str, allowed: &[u16]) -> Result<Url, StatusCode> {
    if input.len() > 8192 || input.contains('\\') || input.chars().any(char::is_control) {
        return Err(BAD);
    }
    let (host, port, path) = if input.starts_with('/') {
        ("localhost", current, input)
    } else {
        let (host, rest) = if let Some(rest) = input.strip_prefix("http://127.0.0.1:") {
            ("127.0.0.1", rest)
        } else {
            (
                "localhost",
                input
                    .strip_prefix("http://localhost:")
                    .or_else(|| input.strip_prefix(':'))
                    .ok_or(BAD)?,
            )
        };
        let pos = rest.find('/').unwrap_or(rest.len());
        (host, selected_port(&rest[..pos]).ok_or(BAD)?, &rest[pos..])
    };
    if !allowed.contains(&port) || path.starts_with("//") {
        return Err(BAD);
    }
    let url = Url::parse(&format!("http://{host}:{port}{path}")).map_err(|_| BAD)?;
    if url.path().starts_with("//") {
        return Err(BAD);
    }
    Ok(url)
}

type Slot = tokio::sync::Mutex<Option<Session>>;

#[derive(Default)]
pub(crate) struct Previews {
    #[cfg(test)]
    mock: Mutex<Option<browser::CdpClient>>,
    ports: ports::Cache,
    devices: Mutex<HashMap<Uuid, Arc<Slot>>>,
}

impl Previews {
    fn slot(&self, id: Uuid) -> Arc<Slot> {
        self.devices.lock().unwrap().entry(id).or_default().clone()
    }

    pub(crate) fn cancel(&self, id: Uuid) {
        self.devices.lock().unwrap().remove(&id);
    }

    pub(crate) fn shutdown(&self) {
        self.devices.lock().unwrap().clear();
    }
}

async fn expire(slot: std::sync::Weak<Slot>, idle: Duration) {
    let mut until = Instant::now() + idle;
    loop {
        tokio::time::sleep_until(until).await;
        let Some(slot) = slot.upgrade() else { return };
        let mut active = slot.lock().await;
        let Some(session) = active.as_ref() else {
            return;
        };
        until = session.used + idle;
        if until <= Instant::now() {
            *active = None;
            return;
        }
    }
}

pub(super) async fn preview(
    State(state): State<AppState>,
    Extension(device): Extension<DeviceAdmission>,
    Query(query): Query<PreviewQuery>,
) -> Result<Response, StatusCode> {
    let previews = &state.previews;
    let slot = previews.slot(device.device_id);
    match (query.port, query.target, query.frame, query.force) {
        (None, None, Some(1), force @ (None | Some(0 | 1))) => {
            let wait = async {
                let frames = {
                    let mut active = slot.lock().await;
                    let Some(session) = active.as_mut() else {
                        return StatusCode::NO_CONTENT.into_response();
                    };
                    session.used = Instant::now();
                    session.frames.clone()
                };
                frames.next(force == Some(1)).await
            };
            Ok(tokio::time::timeout(Duration::from_millis(1200), wait)
                .await
                .unwrap_or_else(|_| StatusCode::ACCEPTED.into_response()))
        }
        (None, None, None, None) => {
            let ports = previews.ports.list(&state).await;
            let active = slot.lock().await;
            let session = match active.as_ref() {
                Some(session) => Some(session.state().await?),
                None => None,
            };
            let port = session
                .as_ref()
                .map(|s| s.port)
                .or_else(|| ports.first().map(|p| p.port));
            Ok(Json(json!({
                "port": port,
                "ports": ports,
                "session": session,
                "screencast": browser::chrome_available()
            }))
            .into_response())
        }
        (Some(port), Some(target), None, None) => {
            if ports::configured(&state) != Some(port)
                || !previews
                    .ports
                    .list(&state)
                    .await
                    .iter()
                    .any(|p| p.port == port)
            {
                return Err(StatusCode::FORBIDDEN);
            }
            fetch(Some(port), port, &target).await
        }
        _ => Err(BAD),
    }
}

pub(super) async fn control(
    State(state): State<AppState>,
    Extension(device): Extension<DeviceAdmission>,
    Json(action): Json<Action>,
) -> Result<Json<Value>, StatusCode> {
    let slot = state.previews.slot(device.device_id);
    let mut active = slot.lock().await;
    if matches!(action, Action::Close) {
        *active = None;
        return Ok(Json(json!({"closed":true})));
    }
    let allowed = if matches!(
        action,
        Action::Open { .. }
            | Action::Navigate { .. }
            | Action::Back
            | Action::Forward
            | Action::Reload
    ) {
        let ports = state.previews.ports.list(&state).await;
        Some(ports.into_iter().map(|p| p.port).collect::<Vec<_>>())
    } else {
        None
    };
    if let Action::Open {
        port,
        path,
        viewport,
    } = &action
    {
        if !path.starts_with('/') {
            return Err(BAD);
        }
        let url = navigation(*port, path, allowed.as_deref().unwrap_or_default())?;
        if active.is_none() {
            #[cfg(test)]
            let mock = state.previews.mock.lock().unwrap().take();
            let mut session = Session::start(
                allowed.unwrap_or_default(),
                *viewport,
                #[cfg(test)]
                mock,
            )
            .await?;
            session.open(url, *viewport).await?;
            let response = session.refresh().await?;
            session.reap_when_idle(&slot);
            *active = Some(session);
            return Ok(response);
        }
    }
    let session = active.as_mut().ok_or(StatusCode::NOT_FOUND)?;
    session.used = Instant::now();
    if let Some(ports) = allowed {
        *session.allowed.write().unwrap() = ports;
    }
    // Input can submit a form and replace the document. A synchronous
    // capture during that transition can stall until the CDP timeout even
    // though the POST succeeded. Let the running screencast deliver the
    // next paint, without holding the device lock or replaying the input.
    let input = matches!(
        action,
        Action::Tap { .. } | Action::Wheel { .. } | Action::Type { .. } | Action::Key { .. }
    );
    session.apply(action).await?;
    if input {
        Ok(Json(json!(session.state().await?)))
    } else {
        session.refresh().await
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
