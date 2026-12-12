//! Bounded settings migrations. The rule from the reconstructed design: small
//! upgrades may run before the first window, long ones must not. This stays
//! in-memory and O(1), so it is safe on the critical path.

use crate::AppSettings;

/// Current settings schema version.
pub const CURRENT_VERSION: u32 = 1;

/// Parse a raw settings document, applying any cheap forward migrations.
///
/// Today there is a single version, so this is just a tolerant parse: unknown
/// top-level fields are retained and missing fields default. When a v2 lands, branch on a
/// `version` field here and transform the value before deserializing into
/// [`AppSettings`].
pub fn upgrade(raw: &str) -> Result<AppSettings, serde_json::Error> {
    let value: serde_json::Value = serde_json::from_str(raw)?;
    let version = value.get("version").and_then(|v| v.as_u64()).unwrap_or(1);
    if version > u64::from(CURRENT_VERSION) {
        tracing::warn!(version, "settings newer than this build; reading leniently");
    }
    match serde_json::from_value(value) {
        Ok(settings) => Ok(settings),
        Err(_) if version > u64::from(CURRENT_VERSION) => Ok(AppSettings {
            // A future enum or field type may be unreadable. Keep the document
            // read-only even when the known settings have to use defaults.
            version: u32::try_from(version).unwrap_or(u32::MAX),
            recovery_notice: Some(
                "Settings were created by a newer build and are read-only.".into(),
            ),
            ..AppSettings::default()
        }),
        Err(error) => Err(error),
    }
}
