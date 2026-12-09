//! Native settings file: the first-window-safe load, atomic save, recovery of
//! unreadable documents and background tool detection. Compiled only with the
//! `native` feature; portable hosts load and store the serialized
//! [`AppSettings`] through their own storage.

use std::path::PathBuf;

use crate::{migrations, profile::settings_path, AppSettings, ToolStatusCache};

impl AppSettings {
    /// Cheap load for the critical path: parse the on-disk document only. No
    /// tool detection, no migrations beyond a bounded in-memory upgrade.
    pub fn load_minimal() -> Self {
        Self::load_minimal_from(&settings_path())
    }

    fn load_minimal_from(path: &std::path::Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(raw) => match migrations::upgrade(&raw) {
                Ok(mut settings) => {
                    settings.version = migrations::CURRENT_VERSION;
                    for (key, enabled) in std::mem::take(&mut settings.feature_flag_overrides) {
                        if !enabled {
                            settings.disabled_beta_features.insert(key);
                        }
                    }
                    settings
                }
                Err(error) => {
                    let backup = backup_invalid_settings(path).ok();
                    tracing::warn!(?path, %error, ?backup, "settings parse failed; using defaults");
                    AppSettings {
                        recovery_notice: Some(backup.map_or_else(
                            || "Settings were invalid; Chro restored safe defaults.".into(),
                            |backup| {
                                format!(
                                    "Settings were invalid; safe defaults were restored. Backup: {}",
                                    backup.display()
                                )
                            },
                        )),
                        ..AppSettings::default()
                    }
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => AppSettings::default(),
            Err(error) => {
                tracing::warn!(?path, %error, "settings read failed; using defaults");
                AppSettings {
                    recovery_notice: Some(format!(
                        "Settings could not be read; safe defaults were restored: {error}"
                    )),
                    ..AppSettings::default()
                }
            }
        }
    }

    /// Background step: detect installed agent tools and cache the result.
    pub fn refresh_tool_status(&mut self) {
        self.tools = ToolStatusCache::detect();
    }

    pub fn save(&self) -> anyhow::Result<()> {
        self.save_to(&settings_path())
    }

    fn save_to(&self, path: &std::path::Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temporary = path.with_extension("json.tmp");
        let mut persisted = self.clone();
        persisted.version = migrations::CURRENT_VERSION;
        persisted.recovery_notice = None;
        let bytes = serde_json::to_vec_pretty(&persisted)?;
        {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        std::fs::rename(&temporary, path)?;
        Ok(())
    }
}

fn backup_invalid_settings(path: &std::path::Path) -> std::io::Result<PathBuf> {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let backup = path.with_file_name(format!(
        "settings.recovery-{}-{timestamp}.json",
        std::process::id()
    ));
    std::fs::copy(path, &backup)?;
    Ok(backup)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_settings_recover_with_a_notice_but_missing_files_are_normal() {
        let directory = tempfile::tempdir().unwrap();
        for (case, path, notice) in [
            ("missing", directory.path().join("absent.json"), false),
            ("directory", directory.path().to_path_buf(), true),
        ] {
            let settings = AppSettings::load_minimal_from(&path);
            assert_eq!(
                settings.appearance.theme,
                ui_core::ThemeMode::System,
                "{case}"
            );
            assert_eq!(settings.recovery_notice.is_some(), notice, "{case}");
            if let Some(notice) = settings.recovery_notice {
                assert!(
                    notice.contains("Settings could not be read"),
                    "{case}: {notice}"
                );
            }
        }
    }

    #[test]
    fn legacy_disabled_feature_overrides_migrate_to_beta_opt_outs() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let path = root.join("settings.json");
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(
            &path,
            r#"{"feature_flag_overrides":{"disabled_feature":false,"forced_feature":true}}"#,
        )
        .unwrap();

        let settings = AppSettings::load_minimal_from(&path);

        assert!(settings.feature_flag_overrides.is_empty());
        assert!(settings.disabled_beta_features.contains("disabled_feature"));
        assert!(!settings.disabled_beta_features.contains("forced_feature"));
    }

    #[test]
    fn atomic_save_round_trips_theme_without_temporary_residue() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("new-profile");
        let path = root.join("settings.json");
        let mut settings = AppSettings::default();
        settings.appearance.theme = ui_core::ThemeMode::Dark;
        settings.save_to(&path).unwrap();

        let decoded: AppSettings = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(decoded.version, migrations::CURRENT_VERSION);
        assert_eq!(decoded.appearance.theme, ui_core::ThemeMode::Dark);
        assert!(!path.with_extension("json.tmp").exists());
    }

    #[test]
    fn corrupt_settings_are_backed_up_and_reported_before_defaults_replace_them() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        std::fs::write(&path, b"{ definitely not json").unwrap();

        let settings = AppSettings::load_minimal_from(&path);
        assert_eq!(settings.version, migrations::CURRENT_VERSION);
        let notice = settings.recovery_notice.expect("recovery is user-visible");
        assert!(notice.contains("Backup:"));
        let backups = std::fs::read_dir(directory.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains("recovery-"))
            .collect::<Vec<_>>();
        assert_eq!(backups.len(), 1);
        assert_eq!(
            std::fs::read(backups[0].path()).unwrap(),
            b"{ definitely not json"
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"{ definitely not json");
    }
}
