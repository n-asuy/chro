//! The UIKit pieces GPUI cannot draw, each behind a small Rust API the
//! screens call (§33.3 stage 5 of docs/20261114_mobile-app-architecture.md).
//!
//! | Module | What it gives the screens |
//! |---|---|
//! | [`camera`] | the camera permission, and a QR-reading viewfinder placed in a layout |
//! | [`web`] | a `WKWebView` placed in a layout: HTML or a URL, app-served schemes, page messages |
//! | [`diagram`] | Mermaid diagrams drawn in an off-screen web page, as images |
//! | [`photos`] | the system photo picker: the picked images' bytes and type |
//! | [`dictation`] | speech to text into a composer: start, finish, cancel, words so far, permissions |
//! | [`notifications`] | local notifications: permission, post, remove, taps |
//! | [`media`] | PDF pages (PDFKit), the system player (AVKit), a video's first frame |
//! | [`tab_bar`] | the system tab bar placed in a layout: items, badges, the tapped item |
//! | [`native`] | how a UIKit view takes a place in a GPUI layout (used by `camera`, `web` and `tab_bar`) |
//! | [`check`] | `-ChroBridgeCheck`: a sheet driving one bridge, for simulator checks |
//!
//! Every module compiles on macOS too, where the development window has no
//! camera, picker, recognizer or web view: the APIs answer "unavailable" or
//! do nothing, so screens offer nothing that cannot work.
pub mod camera;
pub mod check;
pub mod diagram;
pub mod dictation;
pub mod edit_menu;
pub mod haptics;
pub mod image_viewer;
pub mod keyboard;
pub mod media;
pub mod native;
pub mod notifications;
pub mod photos;
pub mod tab_bar;
pub mod web;
