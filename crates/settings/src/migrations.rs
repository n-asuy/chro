//! Bounded settings migrations. The rule from the reconstructed design: small
//! upgrades may run before the first window, long ones must not. This stays
//! in-memory and O(1), so it is safe on the critical path.

use crate::AppSettings;

/// Current settings schema version.
pub const CURRENT_VERSION: u32 = 1;

/// Parse a raw settings document, applying any cheap forward migrations.
///
/// Today there is a single version, so this is just a tolerant parse: unknown
/// fields are ignored and missing fields default. When a v2 lands, branch on a
/// `version` field here and transform the value before deserializing into
/// [`AppSettings`].
pub fn upgrade(raw: &str) -> Result<AppSettings, serde_json::Error> {
    let value: serde_json::Value = serde_json::from_str(raw)?;
    let version = value.get("version").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
    if version > CURRENT_VERSION {
        tracing::warn!(version, "settings newer than this build; reading leniently");
    }
    serde_json::from_value(value)
}
