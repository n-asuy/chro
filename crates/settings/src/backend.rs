//! Desktop-only preferences. Kept separate from synced server preferences
//! and the window settings snapshots that may be flushed concurrently.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io::Write, path::Path};

use crate::QuitBehavior;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackendEndpointConfig {
    #[default]
    Local,
    Remote {
        url: String,
    },
}

/// `backend.json`: where sessions run and how the app behaves in the
/// background.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredSettings", into = "StoredSettings")]
pub struct BackendSettings {
    pub quit_behavior: QuitBehavior,
    pub start_backend_at_login: bool,
    /// Keep the menu bar (system tray) icon.
    pub show_in_menu_bar: bool,
    /// Hold off idle sleep while a session runs on this computer.
    pub prevent_sleep_while_running: bool,
    pub endpoint: BackendEndpointConfig,
    /// Fields this build does not know, kept on every write.
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl Default for BackendSettings {
    fn default() -> Self {
        StoredSettings::default().into()
    }
}

/// The quit choice before `quit_behavior`: two radios and the quit sheet's
/// "Don't ask again".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LegacyQuitPolicy {
    #[default]
    KeepRunning,
    StopBackend,
}

/// The document on disk. `quit_behavior` wins when present; the two legacy
/// fields are still written so an older build reads the same choice.
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct StoredSettings {
    quit_behavior: Option<QuitBehavior>,
    quit_backend_policy: LegacyQuitPolicy,
    quit_confirmed: bool,
    start_backend_at_login: bool,
    show_in_menu_bar: bool,
    prevent_sleep_while_running: bool,
    endpoint: BackendEndpointConfig,
    #[serde(flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}

impl Default for StoredSettings {
    fn default() -> Self {
        Self {
            quit_behavior: None,
            quit_backend_policy: LegacyQuitPolicy::KeepRunning,
            quit_confirmed: false,
            start_backend_at_login: false,
            show_in_menu_bar: true,
            prevent_sleep_while_running: true,
            endpoint: BackendEndpointConfig::Local,
            extra: BTreeMap::new(),
        }
    }
}

impl From<StoredSettings> for BackendSettings {
    fn from(stored: StoredSettings) -> Self {
        let quit_behavior = stored.quit_behavior.unwrap_or(
            match (stored.quit_backend_policy, stored.quit_confirmed) {
                (LegacyQuitPolicy::StopBackend, _) => QuitBehavior::StopAll,
                (LegacyQuitPolicy::KeepRunning, true) => QuitBehavior::KeepRunning,
                (LegacyQuitPolicy::KeepRunning, false) => QuitBehavior::AskWhileRunning,
            },
        );
        Self {
            quit_behavior,
            start_backend_at_login: stored.start_backend_at_login,
            show_in_menu_bar: stored.show_in_menu_bar,
            prevent_sleep_while_running: stored.prevent_sleep_while_running,
            endpoint: stored.endpoint,
            extra: stored.extra,
        }
    }
}

impl From<BackendSettings> for StoredSettings {
    fn from(settings: BackendSettings) -> Self {
        let (quit_backend_policy, quit_confirmed) = match settings.quit_behavior {
            QuitBehavior::AskWhileRunning => (LegacyQuitPolicy::KeepRunning, false),
            QuitBehavior::KeepRunning => (LegacyQuitPolicy::KeepRunning, true),
            QuitBehavior::StopAll => (LegacyQuitPolicy::StopBackend, false),
        };
        Self {
            quit_behavior: Some(settings.quit_behavior),
            quit_backend_policy,
            quit_confirmed,
            start_backend_at_login: settings.start_backend_at_login,
            show_in_menu_bar: settings.show_in_menu_bar,
            prevent_sleep_while_running: settings.prevent_sleep_while_running,
            endpoint: settings.endpoint,
            extra: settings.extra,
        }
    }
}

impl BackendSettings {
    pub fn load() -> Result<Self> {
        Self::load_in(&crate::app_data_dir())
    }

    pub fn load_in(dir: &Path) -> Result<Self> {
        match fs::read(dir.join("backend.json")) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Merge into the latest document while holding the profile writer lock.
    pub fn update_in(dir: &Path, edit: impl FnOnce(&mut Self)) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("backend.lock"))?;
        lock.lock()?;
        let mut settings = Self::load_in(dir)?;
        edit(&mut settings);
        atomic_write(
            &dir.join("backend.json"),
            &serde_json::to_vec_pretty(&settings)?,
        )?;
        Ok(settings)
    }
}

pub(super) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut temp =
        tempfile::NamedTempFile::new_in(path.parent().context("missing settings directory")?)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

/// Pass this key to the platform credential store. A change of destination
/// must never carry the previous server's credential to a new host.
pub fn backend_token_key(url: &str) -> String {
    format!("com.chro-ai.desktop.backend/{}", url.trim_end_matches('/'))
}

pub fn store_backend_token<T>(
    url: &str,
    token: &str,
    write: impl FnOnce(&str, &str, &[u8]) -> T,
) -> T {
    write(&backend_token_key(url), "owner", token.as_bytes())
}

pub fn read_backend_token(credential: Option<(String, Vec<u8>)>) -> Result<String> {
    let (account, bytes) = credential.context("Missing backend credential")?;
    let token =
        String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("Invalid backend credential"))?;
    anyhow::ensure!(
        account == "owner" && !token.trim().is_empty(),
        "Invalid backend credential"
    );
    Ok(token)
}

pub const BACKEND_LOGIN_ARG: &str = "--chro-start-backend";
const LABEL: &str = "com.chro-ai.desktop.backend";

/// Only manage this app's login item. The caller supplies the LaunchAgents
/// directory, so constructing settings or testing never visits a real one.
pub fn sync_backend_launch_agent(dir: &Path, executable: &Path, enabled: bool) -> Result<()> {
    let path = dir.join(format!("{LABEL}.plist"));
    if !enabled {
        return match fs::remove_file(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => Ok(result?),
        };
    }
    let binary = executable
        .to_str()
        .context("Invalid app path")?
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>Label</key><string>{LABEL}</string>
<key>ProgramArguments</key><array><string>{binary}</string><string>{BACKEND_LOGIN_ARG}</string></array>
<key>RunAtLoad</key><true/>
</dict></plist>
"#
    );
    fs::create_dir_all(dir)?;
    atomic_write(&path, plist.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_preferences_preserve_unknown_fields_and_exclude_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let defaults = BackendSettings::load_in(dir).unwrap();
        assert_eq!(defaults.quit_behavior, QuitBehavior::AskWhileRunning);
        assert!(!defaults.start_backend_at_login);
        assert!(defaults.show_in_menu_bar && defaults.prevent_sleep_while_running);
        assert_eq!(defaults.endpoint, BackendEndpointConfig::Local);
        fs::write(dir.join("backend.json"), r#"{"future":42}"#).unwrap();
        let url = "https://example.test";
        let stored = BackendSettings::update_in(dir, |s| {
            s.endpoint = BackendEndpointConfig::Remote { url: url.into() };
            s.quit_behavior = QuitBehavior::StopAll;
            s.start_backend_at_login = true;
            s.show_in_menu_bar = false;
            s.prevent_sleep_while_running = false;
        })
        .unwrap();
        assert_eq!(stored.extra["future"], 42);
        assert_eq!(stored, BackendSettings::load_in(dir).unwrap());
        let credential = store_backend_token(url, "secret", |key, user, token| {
            assert_ne!(key, backend_token_key("https://other.test"));
            (user.to_string(), token.to_vec())
        });
        assert_eq!(read_backend_token(Some(credential)).unwrap(), "secret");
        assert!(!fs::read_to_string(dir.join("backend.json"))
            .unwrap()
            .contains("secret"));
    }

    #[test]
    fn the_quit_choice_reads_the_two_legacy_fields_and_keeps_writing_them() {
        let read = |json: &str| serde_json::from_str::<BackendSettings>(json).unwrap();
        assert_eq!(read("{}").quit_behavior, QuitBehavior::AskWhileRunning);
        assert_eq!(
            read(r#"{"quit_backend_policy":"keep_running","quit_confirmed":true}"#).quit_behavior,
            QuitBehavior::KeepRunning
        );
        assert_eq!(
            read(r#"{"quit_backend_policy":"stop_backend","quit_confirmed":true}"#).quit_behavior,
            QuitBehavior::StopAll
        );
        // The new field wins over stale legacy fields.
        assert_eq!(
            read(r#"{"quit_behavior":"keep_running","quit_backend_policy":"stop_backend"}"#)
                .quit_behavior,
            QuitBehavior::KeepRunning
        );
        for (behavior, policy, confirmed) in [
            (QuitBehavior::AskWhileRunning, "keep_running", false),
            (QuitBehavior::KeepRunning, "keep_running", true),
            (QuitBehavior::StopAll, "stop_backend", false),
        ] {
            let settings = BackendSettings {
                quit_behavior: behavior,
                ..BackendSettings::default()
            };
            let written = serde_json::to_value(&settings).unwrap();
            assert_eq!(written["quit_backend_policy"], policy);
            assert_eq!(written["quit_confirmed"], confirmed);
            assert_eq!(
                serde_json::from_value::<BackendSettings>(written).unwrap(),
                settings
            );
        }
    }

    #[test]
    fn login_item_is_opt_in_and_removable() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("agents");
        let exe = Path::new("/App & Data/chro");
        sync_backend_launch_agent(&dir, exe, false).unwrap();
        assert!(!dir.exists());
        sync_backend_launch_agent(&dir, exe, true).unwrap();
        let path = dir.join("com.chro-ai.desktop.backend.plist");
        let xml = fs::read_to_string(&path).unwrap();
        assert!(xml.contains("/App &amp; Data/chro") && xml.contains(BACKEND_LOGIN_ARG));
        sync_backend_launch_agent(&dir, exe, false).unwrap();
        assert!(!path.exists());
    }
}
