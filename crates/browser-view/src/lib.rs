//! Browser and document surfaces.
//!
//! The browser is a pane, not the app shell. The portable part is the toolbar,
//! navigation state, the content a surface is asked to show, the documents a
//! surface loads, the validated message channel a mounted surface reports
//! through and the [`SurfaceMount`] contract that puts a host surface into the
//! element tree. The native child webview (its bundled viewers, authorized
//! resource protocol and platform backend) is compiled with the default
//! `native-surface` feature and creates its view lazily, the first time its
//! element is laid out.

pub mod documents;
pub mod mount;
pub mod render;
pub mod surface;
#[cfg(feature = "native-surface")]
pub mod webview;

#[cfg(feature = "native-surface")]
pub use documents::decoded_bundle_count;
pub use documents::{AssetSource, SurfaceAsset, SURFACE_ASSET_PREFIX};
pub use mount::SurfaceMount;
pub use render::{BrowserNav, BrowserView};
pub use surface::{BrowserState, NativeContentKind, NativeSurfaceRequest, SurfaceInbox};
#[cfg(feature = "native-surface")]
pub use webview::{BrowserNativeView, NativeSurface};
