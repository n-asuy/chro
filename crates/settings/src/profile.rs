//! Native profile layout: the data directory, its isolation overrides, the
//! shared server database location and one-time legacy layout migration.
//! Requires a real filesystem and process environment, so it is compiled only
//! with the `native` feature.

use std::{ffi::OsString, path::PathBuf, sync::OnceLock};

use crate::{legacy_data, USER_DATA_DIR_ENV};

/// Where the app keeps its config, database and discovery files.
pub fn app_data_dir() -> PathBuf {
    if let Some(path) = APP_DATA_DIR_OVERRIDE.get() {
        return path.clone();
    }
    app_data_dir_with_override(std::env::var_os("CHRO_GPUI_DATA_DIR"))
}

static APP_DATA_DIR_OVERRIDE: OnceLock<PathBuf> = OnceLock::new();

/// Set an isolated profile before any settings, database or backend service is
/// initialized. Packaged-app regression runs use this instead of touching the
/// user's normal Chro data.
pub fn set_app_data_dir_override(path: PathBuf) -> Result<(), PathBuf> {
    APP_DATA_DIR_OVERRIDE.set(path)
}

fn app_data_dir_with_override(override_dir: Option<OsString>) -> PathBuf {
    if let Some(path) = override_dir.filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    default_app_data_dir()
}

/// The person's own profile directory, used when nothing selects another.
fn default_app_data_dir() -> PathBuf {
    directories::ProjectDirs::from("ai", "Chro", "chro-gpui")
        .map(|d| d.data_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from(".chro-gpui"))
}

pub fn settings_path() -> PathBuf {
    app_data_dir().join("settings.json")
}

/// Migrate only the normal profile. An isolated launch or an explicitly
/// configured data directory must never touch the user's shared data.
pub fn migrate_legacy_server_data() -> anyhow::Result<()> {
    if !isolated_profile_requested()
        && !std::env::var(USER_DATA_DIR_ENV).is_ok_and(|value| !value.trim().is_empty())
    {
        if let Some(base) = platform_app_data_base() {
            legacy_data::migrate(&base)?;
            legacy_data::migrate_executor_profiles(
                &base.join("com.chro-ai.chro"),
                &release_agent_config_dir(),
            )?;
            #[cfg(target_os = "linux")]
            if let Some(dirs) = directories::BaseDirs::new() {
                let legacy_base = dirs.config_dir();
                if legacy_base != base {
                    legacy_data::migrate(legacy_base)?;
                    legacy_data::migrate_profile(&legacy_base.join("chro"), &base.join("chro"))?;
                }
            }
        }
    }
    Ok(())
}

/// Path used by the pinned server/CLI domain database. Explicit GPUI profiles
/// remain fully isolated; normal production launches share the original
/// `chro/db.sqlite` location so upgrade installs retain all task/run state.
pub fn server_database_path() -> PathBuf {
    server_data_dir().join("db.sqlite")
}

/// Shared by the embedded server, standalone server and operator CLI.
pub fn server_data_dir() -> PathBuf {
    if isolated_profile_requested() {
        return app_data_dir().join("backend");
    }
    if let Ok(value) = std::env::var(USER_DATA_DIR_ENV) {
        let value = value.trim();
        if !value.is_empty() {
            return PathBuf::from(value);
        }
    }
    platform_app_data_base()
        .map_or_else(|| app_data_dir().join("backend"), |base| base.join("chro"))
}

/// Explicit runtime selection precedes the active profile's discovery file.
pub fn runtime_file_candidates(file_name: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(path) = std::env::var_os("CHRO_RUNTIME_FILE").filter(|p| !p.is_empty()) {
        paths.push(PathBuf::from(path));
    }
    let path = server_data_dir().join(file_name);
    if !paths.contains(&path) {
        paths.push(path);
    }
    paths
}

/// Config and executor profiles share the same debug and release directory.
pub fn agent_config_dir() -> PathBuf {
    if cfg!(debug_assertions) {
        debug_asset_dir()
    } else {
        release_agent_config_dir()
    }
}

fn release_agent_config_dir() -> PathBuf {
    directories::ProjectDirs::from("com", "chro-ai", "chro")
        .expect("OS did not provide a home directory")
        .data_dir()
        .to_path_buf()
}

pub const ASSET_DIR_ENV: &str = "CHRO_ASSET_DIR";

pub fn debug_asset_dir() -> PathBuf {
    debug_asset_dir_from(std::env::var_os(ASSET_DIR_ENV))
}

fn debug_asset_dir_from(override_dir: Option<OsString>) -> PathBuf {
    override_dir.filter(|path| !path.is_empty()).map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../dev_assets"),
        PathBuf::from,
    )
}

/// Folder name of general-purpose chats inside the documents folder.
pub const CHATS_FOLDER_NAME: &str = "Chro";

/// Where the user's own profile keeps general-purpose chats: `Chro` in the
/// documents folder, where people look for what an agent made. `None` for an
/// isolated profile or an explicit data directory, and when the platform has
/// no documents folder; those servers keep chats beside their database so
/// they never write into the user's folders.
pub fn user_chats_dir() -> Option<PathBuf> {
    user_chats_dir_from(
        isolated_profile_requested(),
        std::env::var_os(USER_DATA_DIR_ENV),
        directories::UserDirs::new().and_then(|dirs| dirs.document_dir().map(PathBuf::from)),
    )
}

fn user_chats_dir_from(
    isolated_profile: bool,
    user_data_dir: Option<OsString>,
    documents: Option<PathBuf>,
) -> Option<PathBuf> {
    let explicit_data_dir =
        user_data_dir.is_some_and(|value| !value.to_string_lossy().trim().is_empty());
    if isolated_profile || explicit_data_dir {
        return None;
    }
    documents.map(|documents| documents.join(CHATS_FOLDER_NAME))
}

/// Server-owned preferences must follow an explicitly isolated GPUI profile.
/// Normal launches leave this unset so upgrades continue sharing the original
/// Chro configuration path selected by the pinned sidecar.
pub fn isolated_server_config_path() -> Option<PathBuf> {
    isolated_profile_requested().then(|| app_data_dir().join("backend/config.json"))
}

/// Explicit selection of a profile other than the person's own, also
/// forwarded to the embedded server and the updater's relaunch. An override
/// naming the default directory selects the person's own profile, so it keeps
/// the shared database, credentials and chats folder.
pub fn isolated_app_data_dir() -> Option<PathBuf> {
    isolated_profile_dir_from(
        APP_DATA_DIR_OVERRIDE.get().cloned(),
        std::env::var_os("CHRO_GPUI_DATA_DIR"),
        &default_app_data_dir(),
    )
}

fn isolated_profile_dir_from(
    cli: Option<PathBuf>,
    env: Option<OsString>,
    default: &std::path::Path,
) -> Option<PathBuf> {
    cli.or_else(|| env.filter(|value| !value.is_empty()).map(PathBuf::from))
        .filter(|selected| selected != default)
}

/// Cloud's opt-in survives a restart, but a fresh profile never checks the
/// keychain just to discover whether the person is signed in.
pub fn cloud_sessions_beta_enabled() -> bool {
    beta_opted_in_at(&beta_features_path(), "cloud_sessions")
}

/// Whether this profile opted into remote hosts: running sessions on a
/// machine whose agent chro drives over its HTTP API.
pub fn remote_hosts_beta_enabled() -> bool {
    beta_opted_in_at(&beta_features_path(), "remote_hosts")
}

fn beta_features_path() -> PathBuf {
    app_data_dir().join("beta-features.json")
}

/// Whether the desktop's beta switches list `key` among the opt-ins.
fn beta_opted_in_at(path: &std::path::Path, key: &str) -> bool {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|value| value.get("chro:beta-features-on")?.as_array().cloned())
        .is_some_and(|keys| keys.iter().any(|stored| stored.as_str() == Some(key)))
}

fn isolated_profile_requested() -> bool {
    isolated_app_data_dir().is_some()
}

fn platform_app_data_base() -> Option<PathBuf> {
    let directories = directories::BaseDirs::new()?;
    Some(directories.data_dir().to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_profile_selection_matches_cli_and_environment_precedence() {
        let default = PathBuf::from("/data/ai.Chro.chro-gpui");
        assert_eq!(isolated_profile_dir_from(None, None, &default), None);
        assert_eq!(
            isolated_profile_dir_from(None, Some(OsString::new()), &default),
            None
        );
        let cli = PathBuf::from("/tmp/cli-profile");
        let env = OsString::from("/tmp/env-profile");
        assert_eq!(
            isolated_profile_dir_from(None, Some(env.clone()), &default),
            Some(PathBuf::from(&env))
        );
        assert_eq!(
            isolated_profile_dir_from(Some(cli.clone()), Some(env), &default),
            Some(cli)
        );
    }

    /// Releases up to 0.1.72 relaunched after an update with `--data-dir`
    /// naming the default directory. That launch is the person's own profile:
    /// treating it as isolated hid every project behind a new empty database.
    #[test]
    fn a_profile_naming_the_default_directory_is_the_users_own_profile() {
        let default = PathBuf::from("/data/ai.Chro.chro-gpui");
        assert_eq!(
            isolated_profile_dir_from(Some(default.clone()), None, &default),
            None
        );
        assert_eq!(
            isolated_profile_dir_from(
                None,
                Some(OsString::from("/data/ai.Chro.chro-gpui/")),
                &default
            ),
            None
        );
        assert_eq!(
            isolated_profile_dir_from(
                Some(PathBuf::from("/data/ai.Chro.chro-gpui/./")),
                None,
                &default
            ),
            None
        );
    }

    #[test]
    fn opt_in_betas_require_a_persisted_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("beta-features.json");
        for key in ["cloud_sessions", "remote_hosts"] {
            assert!(!beta_opted_in_at(&path, key));
            for (contents, enabled) in [
                (format!(r#"{{"chro:beta-features-on":["{key}"]}}"#), true),
                (
                    r#"{"chro:beta-features-on":["edge_toolbar"]}"#.to_string(),
                    false,
                ),
                (r#"{"chro:beta-features-off":[]}"#.to_string(), false),
                (format!(r#"{{"chro:beta-features-on":"{key}"}}"#), false),
                (format!(r#"{{"chro:beta-features-off":["{key}"]}}"#), false),
                ("invalid".to_string(), false),
            ] {
                std::fs::write(&path, contents).unwrap();
                assert_eq!(beta_opted_in_at(&path, key), enabled, "{key}");
            }
        }
        std::fs::write(&path, r#"{"chro:beta-features-on":["remote_hosts"]}"#).unwrap();
        assert!(!beta_opted_in_at(&path, "cloud_sessions"));
    }

    #[test]
    fn only_the_users_own_profile_keeps_chats_in_documents() {
        let documents = Some(PathBuf::from("/Users/me/Documents"));
        assert_eq!(
            user_chats_dir_from(false, None, documents.clone()),
            Some(PathBuf::from("/Users/me/Documents/Chro"))
        );
        assert_eq!(
            user_chats_dir_from(false, Some(OsString::from(" ")), documents.clone()),
            Some(PathBuf::from("/Users/me/Documents/Chro"))
        );
        assert_eq!(user_chats_dir_from(true, None, documents.clone()), None);
        assert_eq!(
            user_chats_dir_from(false, Some(OsString::from("/tmp/data")), documents),
            None
        );
        assert_eq!(user_chats_dir_from(false, None, None), None);
    }

    #[test]
    fn explicit_data_directory_override_is_isolated_and_empty_is_ignored() {
        let isolated = app_data_dir_with_override(Some(OsString::from("/tmp/chro-isolated")));
        assert_eq!(isolated, PathBuf::from("/tmp/chro-isolated"));
        assert_eq!(
            app_data_dir_with_override(Some(OsString::new())),
            app_data_dir_with_override(None)
        );
    }
}

#[cfg(test)]
mod shared_path_tests {
    #[test]
    fn server_data_uses_the_platform_data_directory_on_every_platform() {
        assert_eq!(
            super::platform_app_data_base(),
            directories::BaseDirs::new().map(|dirs| dirs.data_dir().to_path_buf())
        );
    }
    #[test]
    fn settings_does_not_detect_agent_executables() {
        assert!(
            !include_str!("lib.rs").contains("pub mod tool_status;"),
            "agent availability belongs to the server"
        );
    }
}

#[cfg(test)]
mod asset_path_tests {
    use super::*;
    #[test]
    fn debug_assets_ignore_empty_overrides() {
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../dev_assets");
        assert_eq!(debug_asset_dir_from(None), source);
        assert_eq!(debug_asset_dir_from(Some(OsString::new())), source);
        assert_eq!(
            debug_asset_dir_from(Some("/profile".into())),
            PathBuf::from("/profile")
        );
    }
    #[test]
    fn release_assets_keep_the_shipped_profile_location() {
        assert_eq!(
            release_agent_config_dir(),
            directories::ProjectDirs::from("com", "chro-ai", "chro")
                .unwrap()
                .data_dir()
        );
    }
}
