//! Application settings, project config, shell hooks, and agent-tool detection.
//!
//! Reproduces the settings crate of the reconstructed design: a minimal load
//! path that never blocks the first window, plus cached tool/model detection
//! that the chat provider registry consumes. Holds no UI framework types.
//!
//! The settings values, provider kinds and tool status types are portable.
//! Everything that reads the filesystem or process environment (the profile
//! directory, the settings file, legacy migration, shell hooks and tool
//! detection) is compiled only with the default `native` feature; portable
//! hosts inject preloaded settings and provider status instead.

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
pub mod tool_status;

pub use config::{ProjectConfig, ProjectConfigStatus};
#[cfg(feature = "native")]
pub use profile::{
    app_data_dir, cloud_sessions_beta_enabled, isolated_app_data_dir, isolated_server_config_path,
    migrate_legacy_server_data, remote_hosts_beta_enabled, server_database_path,
    set_app_data_dir_override, settings_path,
};
#[cfg(feature = "native")]
pub use shell_hooks::ShellHooks;
pub use tool_status::{ProviderKind, ToolStatus, ToolStatusCache};

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Environment override shared by the desktop and CLI binaries.
pub const USER_DATA_DIR_ENV: &str = "CHRO_USER_DATA_DIR";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AiSettings {
    /// Provider used for new sessions when nothing else is specified.
    pub default_provider: Option<ProviderKind>,
    pub default_model: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShellSettings {
    /// Capture the login shell environment for spawned terminals.
    pub capture_login_env: bool,
    /// Hard cap on the login-shell probe so it never blocks the UI forever.
    pub capture_timeout_ms: u64,
}

impl Default for ShellSettings {
    fn default() -> Self {
        Self {
            capture_login_env: true,
            capture_timeout_ms: 7000,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KeybindingSettings {
    /// User keybinding overrides, keyed by action name.
    pub overrides: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectSettings {
    /// Recently opened project roots, most-recent first.
    pub recent: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppearanceSettings {
    #[serde(default)]
    pub theme: ui_core::ThemeMode,
}

/// The whole settings document. `load_minimal` is the fast, first-window-safe
/// path; tool detection is filled in afterward by `refresh_tool_status`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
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
    #[serde(default, skip_serializing)]
    pub tools: ToolStatusCache,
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
            version: migrations::CURRENT_VERSION,
            appearance: AppearanceSettings::default(),
            ai: AiSettings::default(),
            shell: ShellSettings::default(),
            keybindings: KeybindingSettings::default(),
            projects: ProjectSettings::default(),
            feature_flag_overrides: std::collections::BTreeMap::new(),
            disabled_beta_features: std::collections::BTreeSet::new(),
            tools: ToolStatusCache::default(),
            recovery_notice: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
