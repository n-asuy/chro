//! Chrome driver for previews and parity tests: a thin, native CDP layer over a real
//! Chrome. It owns one CDP WebSocket and offers the recipes the web parity
//! suite drives a page with: navigation, coordinate clicks, typing, key
//! presses, screenshots and raw page-scoped commands.
//!
//! The CDP know-how (WS discovery across Chrome 136/144/147, real-page
//! selection, per-session domain enablement, stale-session re-attach, the key
//! descriptor table) is ported from a reference Python CDP automation daemon;
//! that daemon's own surface — a Python CLI, a Unix-socket layer, and
//! self-editing helpers — is deliberately not.

mod discovery;
mod error;
mod launch;
mod protocol;
mod transport;

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::sync::broadcast;

pub use error::{BrowserError, Result};
pub use launch::{chrome_available, debug_ports, LaunchConfig};
pub use transport::{CdpClient, CdpEvent};

use launch::ChromeProcess;
use protocol::{is_internal_url, KeyDescriptor};

/// Mouse button for [`Browser::click`].
#[derive(Debug, Clone, Copy)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

impl MouseButton {
    fn as_cdp(self) -> &'static str {
        match self {
            MouseButton::Left => "left",
            MouseButton::Middle => "middle",
            MouseButton::Right => "right",
        }
    }
}

/// The attached page's target, address and title.
#[derive(Debug, Clone)]
pub struct PageState {
    pub target_id: String,
    pub url: String,
    pub title: String,
}

/// The flat CDP session + target the engine is currently driving.
#[derive(Clone)]
struct Attached {
    session_id: String,
    target_id: String,
}

/// A live automation browser. Cheap to share behind an `Arc`; all methods take
/// `&self`. Dropping it kills the Chrome process.
pub struct Browser {
    chrome: Mutex<Option<ChromeProcess>>,
    pinned: bool,
    cdp: CdpClient,
    attached: Arc<Mutex<Attached>>,
}

impl Browser {
    /// Launch a dedicated Chrome, connect over CDP, and attach to a page.
    pub async fn launch(config: LaunchConfig) -> Result<Self> {
        Self::start(config, false).await
    }

    /// A preview may only drive the original target, where request restrictions
    /// were installed. Never recover a stale session by attaching to a popup.
    pub async fn launch_preview(profile: std::path::PathBuf, proxy: u16) -> Result<Self> {
        Self::start(
            LaunchConfig {
                user_data_dir: profile,
                headless: true,
                start_url: Some("about:blank".into()),
                extra_args: vec![
                    format!("--proxy-server=socks5://127.0.0.1:{proxy}"),
                    "--proxy-bypass-list=<-loopback>".into(),
                    "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1".into(),
                    "--force-webrtc-ip-handling-policy=disable_non_proxied_udp".into(),
                    "--disable-quic".into(),
                    "--disable-background-networking".into(),
                    "--disable-extensions".into(),
                    "--disable-sync".into(),
                ],
            },
            true,
        )
        .await
    }

    async fn start(config: LaunchConfig, pinned: bool) -> Result<Self> {
        let chrome = launch::launch(config, pinned)?;
        let ws_url = discovery::resolve_ws_url(chrome.port, &chrome.user_data_dir).await?;
        let cdp = CdpClient::connect(&ws_url).await?;

        let mut browser = Self::attach(cdp).await?;
        browser.chrome = Mutex::new(Some(chrome));
        browser.pinned = pinned;
        Ok(browser)
    }

    /// Attach to an externally owned transport without taking process ownership.
    pub async fn attach(cdp: CdpClient) -> Result<Self> {
        let attached = attach_first_page(&cdp).await?;
        let browser = Self {
            chrome: Mutex::new(None),
            pinned: true,
            cdp,
            attached: Arc::new(Mutex::new(attached)),
        };
        Ok(browser)
    }

    /// The underlying CDP connection, for raw commands and events.
    pub fn cdp(&self) -> CdpClient {
        self.cdp.clone()
    }

    /// Subscribe to CDP events. Convenience wrapper over [`CdpClient::events`].
    pub fn events(&self) -> broadcast::Receiver<CdpEvent> {
        self.cdp.events()
    }

    /// The flat CDP session id the engine is currently driving. Used to filter
    /// the event stream to the attached page.
    pub fn session_id(&self) -> String {
        self.attached
            .lock()
            .expect("attached mutex poisoned")
            .session_id
            .clone()
    }

    // --- navigation ---

    /// Navigate the attached page to `url`.
    pub async fn navigate(&self, url: &str) -> Result<()> {
        self.send_page("Page.navigate", json!({ "url": url }))
            .await?;
        Ok(())
    }

    /// Resolve the attached page's address via `Target.getTargetInfo`
    /// (browser-level — no session id, per the CDP contract).
    pub async fn page_state(&self) -> Result<PageState> {
        let target_id = self
            .attached
            .lock()
            .expect("attached mutex poisoned")
            .target_id
            .clone();
        let result = self
            .cdp
            .send(
                "Target.getTargetInfo",
                json!({ "targetId": target_id }),
                None,
            )
            .await?;
        let info = result.get("targetInfo").cloned().unwrap_or(result);
        Ok(PageState {
            target_id: str_field(&info, "targetId"),
            url: str_field(&info, "url"),
            title: str_field(&info, "title"),
        })
    }

    // --- input (coordinates in CSS pixels) ---

    /// Click at viewport coordinates: a pressed/released pair, matching the
    /// reference daemon's coordinate click.
    pub async fn click(&self, x: f64, y: f64, button: MouseButton, clicks: u32) -> Result<()> {
        let base = json!({
            "x": x, "y": y, "button": button.as_cdp(), "clickCount": clicks,
        });
        let mut pressed = base.clone();
        pressed["type"] = json!("mousePressed");
        let mut released = base;
        released["type"] = json!("mouseReleased");
        self.send_page("Input.dispatchMouseEvent", pressed).await?;
        self.send_page("Input.dispatchMouseEvent", released).await?;
        Ok(())
    }

    /// Insert text directly. Fast, but bypasses framework key listeners — for
    /// controlled inputs the renderer should send discrete key presses.
    pub async fn type_text(&self, text: &str) -> Result<()> {
        self.send_page("Input.insertText", json!({ "text": text }))
            .await?;
        Ok(())
    }

    /// Press a key with an optional modifier bitfield (1=Alt, 2=Ctrl, 4=Meta,
    /// 8=Shift).
    ///
    /// A printable key sends a `keyDown` carrying `text` then a `keyUp`. A
    /// `keyDown` with `text` already makes Chrome synthesize the keypress and
    /// the character insertion (the same path Puppeteer uses), so we must NOT
    /// also send a separate `char` event — doing both inserts the character
    /// twice (the "double typing" bug). Named keys (Enter, Arrow*, …) carry no
    /// text and just fire keyDown/keyUp with their virtual key code.
    pub async fn press_key(&self, key: &str, modifiers: i64) -> Result<()> {
        let d = KeyDescriptor::resolve(key);
        let mut down = json!({
            "type": "keyDown",
            "key": d.key,
            "code": d.code,
            "modifiers": modifiers,
            "windowsVirtualKeyCode": d.windows_virtual_key_code,
            "nativeVirtualKeyCode": d.windows_virtual_key_code,
        });
        if !d.text.is_empty() {
            down["text"] = json!(d.text);
        }
        self.send_page("Input.dispatchKeyEvent", down).await?;

        let up = json!({
            "type": "keyUp",
            "key": d.key,
            "code": d.code,
            "modifiers": modifiers,
            "windowsVirtualKeyCode": d.windows_virtual_key_code,
            "nativeVirtualKeyCode": d.windows_virtual_key_code,
        });
        self.send_page("Input.dispatchKeyEvent", up).await?;
        Ok(())
    }

    // --- visual ---

    /// One-shot PNG screenshot of the viewport, base64-encoded (the form CDP
    /// returns and the form image-aware agents consume).
    pub async fn capture_screenshot(&self) -> Result<String> {
        let result = self
            .send_page("Page.captureScreenshot", json!({ "format": "png" }))
            .await?;
        Ok(str_field(&result, "data"))
    }

    /// Explicit shutdown: kill Chrome. Also runs on drop.
    pub fn shutdown(&self) {
        self.chrome.lock().expect("chrome mutex poisoned").take();
    }

    // --- internals ---

    fn set_attached(&self, session_id: String, target_id: String) {
        let mut guard = self.attached.lock().expect("attached mutex poisoned");
        guard.session_id = session_id;
        guard.target_id = target_id;
    }

    /// Send a page-scoped command on the current session, re-attaching once if
    /// the session went stale (tab closed/navigated out from under us). Ported
    /// from the daemon's "Session with given id not found" recovery.
    pub async fn send_page(&self, method: &str, params: Value) -> Result<Value> {
        let session_id = self.session_id();
        match self
            .cdp
            .send(method, params.clone(), Some(&session_id))
            .await
        {
            Ok(value) => Ok(value),
            Err(BrowserError::Protocol { message, .. })
                if !self.pinned && message.contains("Session with given id not found") =>
            {
                tracing::warn!(%session_id, "stale CDP session, re-attaching");
                let fresh = attach_first_page(&self.cdp).await?;
                let new_session = fresh.session_id.clone();
                self.set_attached(fresh.session_id, fresh.target_id);
                self.cdp.send(method, params, Some(&new_session)).await
            }
            Err(other) => Err(other),
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Attach to a real page (creating an `about:blank` if none exists), enable the
/// default domains, and return the resulting session/target. Ported from
/// `daemon.py:attach_first_page`.
async fn attach_first_page(cdp: &CdpClient) -> Result<Attached> {
    let result = cdp.send("Target.getTargets", json!({}), None).await?;
    let infos = result
        .get("targetInfos")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let real_page = infos.iter().find(|t| {
        t.get("type").and_then(Value::as_str) == Some("page")
            && !is_internal_url(t.get("url").and_then(Value::as_str).unwrap_or(""))
    });

    let target_id = match real_page {
        Some(t) => str_field(t, "targetId"),
        None => {
            // No real page — create one rather than attaching to the omnibox popup.
            let created = cdp
                .send("Target.createTarget", json!({ "url": "about:blank" }), None)
                .await?;
            str_field(&created, "targetId")
        }
    };
    if target_id.is_empty() {
        return Err(BrowserError::NoPage);
    }

    let attach = cdp
        .send(
            "Target.attachToTarget",
            json!({ "targetId": target_id, "flatten": true }),
            None,
        )
        .await?;
    let session_id = str_field(&attach, "sessionId");
    if session_id.is_empty() {
        return Err(BrowserError::UnexpectedResponse {
            method: "Target.attachToTarget".into(),
            detail: "missing sessionId".into(),
        });
    }

    enable_default_domains(cdp, &session_id).await;
    Ok(Attached {
        session_id,
        target_id,
    })
}

/// Enable Page/DOM/Runtime/Network on a fresh session. Each new flat session
/// starts with all domains disabled, so without this the load and console
/// events never fire (daemon.py `_enable_default_domains`). Run
/// concurrently so the worst case is one round trip, not four. Best-effort:
/// an individual enable failure is logged, not fatal.
async fn enable_default_domains(cdp: &CdpClient, session_id: &str) {
    let domains = ["Page", "DOM", "Runtime", "Network"];
    let futures = domains.iter().map(|domain| {
        let method = format!("{domain}.enable");
        async move {
            if let Err(e) = cdp.send(&method, json!({}), Some(session_id)).await {
                tracing::warn!(domain, error = %e, "enable domain failed");
            }
        }
    });
    futures_util::future::join_all(futures).await;
}

fn str_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}
