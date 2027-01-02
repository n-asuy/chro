//! Application settings, profile paths and shell hooks.
//! Native services are feature gated; portable hosts inject persisted settings.

#[cfg(feature = "native")]
mod backend;
#[cfg(feature = "native")]
pub use backend::*;
#[cfg(feature = "native")]
mod dictation;
#[cfg(feature = "native")]
pub use dictation::*;
#[cfg(feature = "native")]
mod legacy_data;
#[cfg(feature = "native")]
mod profile;
#[cfg(feature = "native")]
mod settings_file;

pub mod config;
pub mod migrations;
#[cfg(feature = "native")]
pub mod shell_hooks;

pub use config::{ProjectConfig, ProjectConfigStatus};
#[cfg(feature = "native")]
pub use profile::{
    agent_config_dir, app_data_dir, cloud_sessions_beta_enabled, debug_asset_dir,
    isolated_app_data_dir, isolated_server_config_path, migrate_legacy_server_data,
    remote_hosts_beta_enabled, runtime_file_candidates, server_data_dir, server_database_path,
    set_app_data_dir_override, settings_path, user_chats_dir, ASSET_DIR_ENV, CHATS_FOLDER_NAME,
};
#[cfg(feature = "native")]
pub use shell_hooks::ShellHooks;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Environment override shared by the desktop and CLI binaries.
pub const USER_DATA_DIR_ENV: &str = "CHRO_USER_DATA_DIR";

/// What ⌘Q does while sessions are running. Quitting with nothing running
/// always closes only the window and leaves the sessions' process resident.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuitBehavior {
    /// Ask whether to keep the running sessions going or stop them.
    #[default]
    AskWhileRunning,
    /// Close the window; running sessions continue in the background.
    KeepRunning,
    /// Stop every running session and quit.
    StopAll,
}

impl QuitBehavior {
    pub const ALL: [Self; 3] = [Self::AskWhileRunning, Self::KeepRunning, Self::StopAll];
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AiSettings {
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, serde_json::Value>,
    /// Legacy provider preference. Preserve unknown names from older or newer
    /// clients; current session defaults are owned by the server config.
    pub default_provider: Option<String>,
    pub default_model: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShellSettings {
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, serde_json::Value>,
    /// Capture the login shell environment for spawned terminals.
    pub capture_login_env: bool,
    /// Hard cap on the login-shell probe so it never blocks the UI forever.
    pub capture_timeout_ms: u64,
}

impl Default for ShellSettings {
    fn default() -> Self {
        Self {
            extra: Default::default(),
            capture_login_env: true,
            capture_timeout_ms: 7000,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KeybindingSettings {
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, serde_json::Value>,
    /// User keybinding overrides, keyed by action name.
    pub overrides: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectSettings {
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, serde_json::Value>,
    /// Recently opened project roots, most-recent first.
    pub recent: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppearanceSettings {
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub theme: ui_core::ThemeMode,
}

/// The whole settings document. `load_minimal` is the first-window-safe path.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    /// Unrecognized top-level settings survive writes by older builds.
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, serde_json::Value>,
    #[serde(default = "current_settings_version")]
    pub version: u32,
    #[serde(default)]
    pub appearance: AppearanceSettings,
    #[serde(default)]
    pub ai: AiSettings,
    #[serde(default)]
    pub shell: ShellSettings,
    #[serde(default)]
    pub keybindings: KeybindingSettings,
    #[serde(default)]
    pub projects: ProjectSettings,
    /// Legacy developer overrides retained only so older settings files load.
    /// New clients use `disabled_beta_features` and never force a server-off
    /// feature on.
    #[serde(default)]
    pub feature_flag_overrides: std::collections::BTreeMap<String, bool>,
    /// Server-offered beta features the user has explicitly opted out of.
    #[serde(default)]
    pub disabled_beta_features: std::collections::BTreeSet<String>,
    /// Set only when startup had to quarantine an unreadable settings file.
    /// It is carried into the first native window and never persisted.
    #[serde(skip)]
    pub recovery_notice: Option<String>,
}

const fn current_settings_version() -> u32 {
    migrations::CURRENT_VERSION
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            extra: Default::default(),
            version: migrations::CURRENT_VERSION,
            appearance: AppearanceSettings::default(),
            ai: AiSettings::default(),
            shell: ShellSettings::default(),
            keybindings: KeybindingSettings::default(),
            projects: ProjectSettings::default(),
            feature_flag_overrides: std::collections::BTreeMap::new(),
            disabled_beta_features: std::collections::BTreeSet::new(),
            recovery_notice: None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SettingsWriteError {
    #[error("settings version {0} is newer than this build; refusing to overwrite it")]
    FutureVersion(u32),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

impl AppSettings {
    /// The same write contract is used by native storage and portable shells.
    pub fn encode_for_storage(&self) -> Result<Vec<u8>, SettingsWriteError> {
        if self.version > migrations::CURRENT_VERSION {
            return Err(SettingsWriteError::FutureVersion(self.version));
        }
        let mut stored = self.clone();
        stored.version = migrations::CURRENT_VERSION;
        Ok(serde_json::to_vec_pretty(&stored)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_encoder_preserves_unknown_settings_and_refuses_future_schemas() {
        let settings = migrations::upgrade(
            r#"{"version":1,"future":{"enabled":true},"appearance":{"future_nested":42}}"#,
        )
        .unwrap();
        let stored: serde_json::Value =
            serde_json::from_slice(&settings.encode_for_storage().unwrap()).unwrap();
        assert_eq!(stored["future"]["enabled"], true);
        assert_eq!(stored["appearance"]["future_nested"], 42);
        let future = migrations::upgrade(r#"{"version":99}"#).unwrap();
        assert!(matches!(
            future.encode_for_storage(),
            Err(SettingsWriteError::FutureVersion(99))
        ));
    }

    #[test]
    fn missing_appearance_defaults_to_system() {
        let settings: AppSettings = serde_json::from_str(r#"{"ai":{}}"#).unwrap();
        assert_eq!(settings.version, migrations::CURRENT_VERSION);
        assert_eq!(settings.appearance.theme, ui_core::ThemeMode::System);
        assert!(settings.feature_flag_overrides.is_empty());
        assert!(settings.disabled_beta_features.is_empty());
    }

    #[test]
    fn feature_flag_overrides_round_trip_as_machine_local_booleans() {
        let mut settings = AppSettings::default();
        settings
            .feature_flag_overrides
            .insert("session_references_popover".into(), true);
        let encoded = serde_json::to_string(&settings).unwrap();
        let decoded: AppSettings = serde_json::from_str(&encoded).unwrap();
        assert_eq!(
            decoded
                .feature_flag_overrides
                .get("session_references_popover"),
            Some(&true)
        );
    }

    #[test]
    fn disabled_beta_features_round_trip() {
        let mut settings = AppSettings::default();
        settings
            .disabled_beta_features
            .insert("session_references_popover".into());
        let encoded = serde_json::to_string(&settings).unwrap();
        let decoded: AppSettings = serde_json::from_str(&encoded).unwrap();
        assert!(decoded
            .disabled_beta_features
            .contains("session_references_popover"));
    }
}

#[cfg(test)]
mod legacy_provider_tests {
    #[test]
    fn legacy_and_future_provider_preferences_survive_storage() {
        for name in [
            "claude",
            "open_code",
            "antigravity",
            "hermes",
            "future-agent",
        ] {
            let source = serde_json::json!({"version": 1, "ai": {"default_provider": name}});
            let settings = super::migrations::upgrade(&source.to_string()).unwrap();
            let stored: serde_json::Value =
                serde_json::from_slice(&settings.encode_for_storage().unwrap()).unwrap();
            assert_eq!(stored["ai"]["default_provider"], name);
        }
    }
}
