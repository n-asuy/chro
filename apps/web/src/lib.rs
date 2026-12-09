//! Browser host adapters for the shared UI. Each adapter implements one
//! `ui_core::host` trait with the browser's own facilities:
//!
//! | Adapter | Trait | Browser mechanism |
//! |---|---|---|
//! | [`WebTransport`] | `Transport` | same-origin `fetch` and `WebSocket` authenticated by the HttpOnly browser-session cookie |
//! | [`WebStorage`] | `Storage` | IndexedDB, one readwrite transaction per compare-and-swap |
//! | [`WebClock`] | `Clock` | `performance.now`, `Date.now`, timers, `Intl` |
//! | [`WebInteraction`] | `Interaction` | async clipboard, file input, `<dialog>`, download links, new tabs |
//! | [`WebRuntime`] | `Runtime` | `hashchange` and environment listeners, notifications, tabs |
//! | [`WebSurfaces`] | `Surfaces`, `SurfaceMount` | DOM frames shown as GPUI native views |
//! | [`WebTerminals`] | `Terminals` | none: a page cannot spawn a pseudo-terminal |
//!
//! | [`WebMedia`] | `Media` | bundled fonts, `<video>` thumbnails, `screen` |
//!
//! [`WebHost`] is all eight over one tab, and [`entry`] starts the client:
//! `#[wasm_bindgen(start)]` runs the W4 design's startup order (plan
//! `docs/parity/20261108_gpui-web-plan.md`, "host-web entry") and opens the
//! shared UI with `shell::init` and `shell::open`. GPUI's resource loaders
//! reach the page's server through [`resources`]. The bundle the client is
//! served from is assembled by `bundle/assemble.mjs`.

mod clock;
pub mod entry;
mod events;
mod frames;
mod host;
mod interaction;
mod js;
mod media;
#[cfg(feature = "parity-probe")]
pub mod parity;
pub mod resources;
mod runtime;
mod storage;
mod surfaces;
mod terminals;
#[cfg(test)]
mod test_support;
mod transport;

use ui_core::host::{Capability, Method, Request, Transport as _};

pub use clock::WebClock;
pub use host::WebHost;
pub use interaction::WebInteraction;
pub use media::WebMedia;
pub use runtime::WebRuntime;
pub use storage::WebStorage;
pub use surfaces::WebSurfaces;
pub use terminals::WebTerminals;
pub use transport::{SEND_BUFFER_LIMIT, WebTransport};

/// Wire revision this client speaks; the server serves a bundle only when
/// its `build.json` carries the same value.
pub const WEB_PROTOCOL: &str = server_contract::WEB_PROTOCOL;

/// What the browser can do for shared UI. Directory picks, external
/// applications, speech, screen capture, the edge window, updates and CLI
/// installation are absent: a page cannot name a server directory, launch
/// a native program, run the native speech engine, or manage the desktop
/// installation.
pub const CAPABILITIES: [Capability; 5] = [
    Capability::ChildSurface,
    Capability::ClipboardRead,
    Capability::ClipboardWrite,
    Capability::FilePick,
    Capability::Notification,
];

/// Why the served bundle cannot run this client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundleMismatch {
    /// `build.json` names another wire revision than [`WEB_PROTOCOL`].
    Protocol { bundle: String },
    /// `build.json` could not be read or parsed.
    Unreadable(String),
}

/// What the served bundle's `build.json` says about the build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleStamp {
    /// The version the bundle was assembled as: the release tag (`v0.1.65`)
    /// for a release, else the product version the desktop app shows
    /// (`0.1.65`).
    pub version: String,
}

impl BundleStamp {
    /// The version the client reports as the product's, as the desktop
    /// reports its package version: the release without the tag's `v`.
    pub fn product_version(&self) -> &str {
        self.version.strip_prefix('v').unwrap_or(&self.version)
    }
}

/// Reads the bundle's `build.json` and compares its protocol with the one
/// compiled into this client. A stale cached client paired with a newer
/// server is caught here, before it misreads the API.
pub async fn read_bundle_stamp(transport: &WebTransport) -> Result<BundleStamp, BundleMismatch> {
    let response = transport
        .request(Request {
            method: Method::Get,
            path_and_query: "/build.json".into(),
            content_type: None,
            body: Vec::new(),
        })
        .await
        .map_err(|error| BundleMismatch::Unreadable(error.to_string()))?;
    if response.status != 200 {
        return Err(BundleMismatch::Unreadable(format!(
            "build.json answered HTTP {}",
            response.status
        )));
    }
    let stamp: serde_json::Value = serde_json::from_slice(&response.body)
        .map_err(|error| BundleMismatch::Unreadable(error.to_string()))?;
    match stamp.get("protocol").and_then(serde_json::Value::as_str) {
        Some(protocol) if protocol == WEB_PROTOCOL => Ok(BundleStamp {
            version: stamp
                .get("version")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| BundleMismatch::Unreadable("build.json has no version".into()))?
                .to_owned(),
        }),
        Some(protocol) => Err(BundleMismatch::Protocol {
            bundle: protocol.to_owned(),
        }),
        None => Err(BundleMismatch::Unreadable(
            "build.json has no protocol".into(),
        )),
    }
}
