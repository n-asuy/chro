//! Chro for Android: the phone companion's screens in Material 3, drawn with
//! GPUI on an Android surface. This build opens a synthetic workspace; it
//! does not pair with a desktop.
pub mod assets;
pub mod fixture;
pub mod lineage;
pub mod m3;
pub mod navigation;
pub mod notices;
pub mod phone;
mod screens;
pub mod store;

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
mod platform;
