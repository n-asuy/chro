//! Facts about the running product that only its host knows. The host sets
//! them once at startup, before any shared UI runs.

use std::sync::OnceLock;

static VERSION: OnceLock<String> = OnceLock::new();

/// Record the product version (`0.1.65`). The first call wins.
pub fn set_version(version: &str) {
    let _ = VERSION.set(version.to_owned());
}

/// The product version the host recorded.
///
/// # Panics
///
/// When the host has not recorded it: shared UI never guesses a version.
pub fn version() -> &'static str {
    VERSION
        .get()
        .map(String::as_str)
        .expect("the host records the product version before shared UI runs")
}

/// The product version, when the host recorded one.
pub fn recorded_version() -> Option<&'static str> {
    VERSION.get().map(String::as_str)
}
