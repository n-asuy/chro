mod assets;
pub mod settings;

pub use assets::{asset_dir, config_path, profiles_path};

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use server_contract::{BaseCodingAgent, ExecutorProfileId};
use thiserror::Error;

const CURRENT_VERSION: u32 = 20;

pub const DEFAULT_MERGE_COMMIT_TEMPLATE: &str =
    "{{title}} (chro {{task_short_id}}){{description_block}}";

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LanguagePreference {
    #[default]
    En,
    Ja,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AppTheme {
    Light,
    Dark,
    /// Follow the operating system's light/dark preference. Resolved to a
    /// concrete light/dark value by the renderer.
    #[default]
    System,
}

/// Application-wide appearance settings. Distinct from `EditorConfig`: the
/// theme here drives the whole app chrome, not just the code editor.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppearanceConfig {
    #[serde(default)]
    pub theme: AppTheme,
    /// Appearance keys chro does not interpret, such as an `accent` seed
    /// written by another client sharing this file. Kept verbatim so saving
    /// any appearance change never drops them.
    #[serde(flatten)]
    pub retained: serde_json::Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditorConfig {
    #[serde(default = "EditorConfig::default_font_size")]
    pub font_size: u8,
    #[serde(default)]
    pub font_family: Option<String>,
    #[serde(default = "EditorConfig::default_line_height")]
    pub line_height: f32,
    #[serde(default)]
    pub show_line_numbers: bool,
    #[serde(default = "EditorConfig::default_line_wrapping")]
    pub line_wrapping: bool,
    #[serde(default = "EditorConfig::default_tab_size")]
    pub tab_size: u8,
    #[serde(default = "EditorConfig::default_indent_with_spaces")]
    pub indent_with_spaces: bool,
    #[serde(default)]
    pub vim_mode: bool,
}

impl EditorConfig {
    fn default_font_size() -> u8 {
        15
    }
    fn default_line_height() -> f32 {
        1.6
    }
    fn default_line_wrapping() -> bool {
        true
    }
    fn default_tab_size() -> u8 {
        4
    }
    fn default_indent_with_spaces() -> bool {
        true
    }
}

impl Default for EditorConfig {
    fn default() -> Self {
        Self {
            font_size: Self::default_font_size(),
            font_family: None,
            line_height: Self::default_line_height(),
            show_line_numbers: false,
            line_wrapping: Self::default_line_wrapping(),
            tab_size: Self::default_tab_size(),
            indent_with_spaces: Self::default_indent_with_spaces(),
            vim_mode: false,
        }
    }
}

/// Desktop notification preferences. Notifications fire from the renderer via
/// the Tauri notification plugin; these gate whether and when.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationConfig {
    #[serde(default = "NotificationConfig::default_true")]
    pub enabled: bool,
    /// Notify when an agent task run finishes (completed or failed).
    #[serde(default = "NotificationConfig::default_true")]
    pub on_task_complete: bool,
    /// Notify when an agent blocks on an AskUserQuestion and needs an answer.
    #[serde(default = "NotificationConfig::default_true")]
    pub on_input_needed: bool,
}

impl NotificationConfig {
    fn default_true() -> bool {
        true
    }
}

impl Default for NotificationConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            on_task_complete: true,
            on_input_needed: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Fields owned by other clients sharing this configuration.
    #[serde(flatten)]
    pub retained: serde_json::Map<String, Value>,
    pub version: u32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub executor_profile: ExecutorProfileId,
    pub github_token: Option<String>,
    pub language: LanguagePreference,
    #[serde(default)]
    pub show_hidden_entries: bool,
    #[serde(default)]
    pub editor: EditorConfig,
    #[serde(default)]
    pub appearance: AppearanceConfig,
    #[serde(default)]
    pub notifications: NotificationConfig,
    #[serde(default)]
    pub merge_commit_template: Option<String>,
    /// Opaque JSON blob for frontend UI state (panel widths, sidebar collapsed, etc.).
    #[serde(default)]
    pub ui_state: serde_json::Map<String, Value>,
    #[serde(default)]
    pub mobile_pairing: MobilePairingConfig,
    /// Extra launch arguments per agent CLI, one shell-style string each,
    /// validated by `executors::validate_launch_args` before they are stored.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_launch_args: BTreeMap<BaseCodingAgent, String>,
    /// Agents whose question tool is turned off; it is on for every other one.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub question_tool_disabled: BTreeSet<BaseCodingAgent>,
    /// How much disk, in GB (1024³ bytes), the worktrees only archived
    /// sessions use may take before the oldest archives lose theirs. `0`
    /// keeps every archived worktree. See [`Config::archived_worktree_limit_bytes`].
    #[serde(default = "default_archived_worktree_limit_gb")]
    pub archived_worktree_limit_gb: u32,
    /// Archive a session as soon as its work merges (chro's own merge or its
    /// pull request) and remove its worktree unless the worktree must stay.
    #[serde(default)]
    pub auto_archive_after_merge: bool,
}

pub const DEFAULT_ARCHIVED_WORKTREE_LIMIT_GB: u32 = 100;
const BYTES_PER_GB: u64 = 1024 * 1024 * 1024;

fn default_archived_worktree_limit_gb() -> u32 {
    DEFAULT_ARCHIVED_WORKTREE_LIMIT_GB
}

impl Config {
    /// The archived-worktree limit in bytes; `None` when there is no limit.
    pub fn archived_worktree_limit_bytes(&self) -> Option<u64> {
        (self.archived_worktree_limit_gb > 0)
            .then(|| u64::from(self.archived_worktree_limit_gb) * BYTES_PER_GB)
    }
}

/// Addresses the user typed for phone pairing, beside the detected ones.
/// The server validates them before they are stored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobilePairingConfig {
    /// Saved custom addresses, in the order they were added.
    #[serde(default)]
    pub custom_addresses: Vec<String>,
    /// The custom address pairing codes advertise; `None` uses a detected one.
    #[serde(default)]
    pub selected_custom_address: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        let now = Utc::now();
        Self {
            retained: serde_json::Map::new(),
            version: CURRENT_VERSION,
            created_at: now,
            updated_at: now,
            executor_profile: ExecutorProfileId::default(),
            github_token: None,
            language: LanguagePreference::default(),
            show_hidden_entries: false,
            editor: EditorConfig::default(),
            appearance: AppearanceConfig::default(),
            notifications: NotificationConfig::default(),
            merge_commit_template: None,
            ui_state: serde_json::Map::new(),
            mobile_pairing: MobilePairingConfig::default(),
            agent_launch_args: BTreeMap::new(),
            question_tool_disabled: BTreeSet::new(),
            archived_worktree_limit_gb: DEFAULT_ARCHIVED_WORKTREE_LIMIT_GB,
            auto_archive_after_merge: false,
        }
    }
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("Unsupported config version {0}")]
    UnsupportedVersion(u32),
}

#[derive(Debug, Clone)]
pub struct ConfigService {
    location: PathBuf,
}

impl ConfigService {
    pub fn new(path: impl AsRef<Path>) -> Self {
        Self {
            location: path.as_ref().to_path_buf(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.location
    }

    pub fn load(&self) -> Result<Config, ConfigError> {
        if !self.location.exists() {
            return Ok(Config::default());
        }

        let raw = fs::read_to_string(&self.location)?;
        let mut json: Value = serde_json::from_str(&raw)?;
        migrate_config(&mut json)?;
        let mut config: Config = serde_json::from_value(json)?;
        config.updated_at = Utc::now();
        Ok(config)
    }

    pub fn save(&self, mut config: Config) -> Result<(), ConfigError> {
        config.version = CURRENT_VERSION;
        config.updated_at = Utc::now();
        let parent = self
            .location
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        fs::create_dir_all(&parent)?;
        write_replacing(
            &parent,
            &self.location,
            &serde_json::to_vec_pretty(&config)?,
        )?;
        Ok(())
    }
}

fn write_replacing(dir: &Path, path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let name = path
        .file_name()
        .map_or_else(|| "config".into(), |name| name.to_string_lossy());
    let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temporary = dir.join(format!(".{name}.{}.{unique}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let written = (|| {
        let mut file = options.open(&temporary)?;
        if let Ok(metadata) = fs::metadata(path) {
            file.set_permissions(metadata.permissions())?;
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

/// Render a merge commit message from a template string.
///
/// Supported tokens:
/// - `{{title}}` – task title
/// - `{{task_id}}` – full task UUID
/// - `{{task_short_id}}` – 8-char short id
/// - `{{description}}` – task description (empty string when absent)
/// - `{{description_block}}` – `\n\n<description>` when present, empty otherwise
pub fn render_merge_commit_template(
    template: &str,
    title: &str,
    task_id: &str,
    task_short_id: &str,
    description: Option<&str>,
) -> String {
    let desc = description.unwrap_or("");
    let desc_block = if desc.is_empty() {
        String::new()
    } else {
        format!("\n\n{desc}")
    };
    template
        .replace("{{title}}", title)
        .replace("{{task_id}}", task_id)
        .replace("{{task_short_id}}", task_short_id)
        .replace("{{description}}", desc)
        .replace("{{description_block}}", &desc_block)
}

fn migrate_config(json: &mut Value) -> Result<(), ConfigError> {
    let version = json
        .get("version")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(1);

    if version > CURRENT_VERSION {
        return Err(ConfigError::UnsupportedVersion(version));
    }

    if version < 2 {
        let executor = json
            .get_mut("executor_profile")
            .and_then(Value::as_object_mut);
        if executor.is_none() {
            json["executor_profile"] = serde_json::json!({
                "name": "claude-desktop",
                "provider": "anthropic",
                "temperature": 0.2,
                "max_tokens": 4000
            });
        }
        json["version"] = Value::from(2);
    }

    if json
        .get("version")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(2)
        < 3
    {
        json["version"] = Value::from(3);
        json["created_at"] = json
            .get("created_at")
            .cloned()
            .unwrap_or_else(|| Value::from(Utc::now().to_rfc3339()));
        json["updated_at"] = Value::from(Utc::now().to_rfc3339());
    }

    if json
        .get("version")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(3)
        < 4
    {
        json["version"] = Value::from(4);
    }

    if json
        .get("version")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(4)
        < 5
    {
        json["version"] = Value::from(5);
    }

    if json
        .get("version")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(5)
        < 6
    {
        json["version"] = Value::from(6);
    }

    if json
        .get("version")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(6)
        < 7
    {
        if let Some(executor) = json
            .get_mut("executor_profile")
            .and_then(Value::as_object_mut)
        {
            executor.insert("plan_mode".into(), Value::Bool(false));
            executor.insert("dangerously_skip_permissions".into(), Value::Bool(true));
        }
        json["version"] = Value::from(7);
    }

    if json
        .get("version")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(7)
        < 8
    {
        json["executor_profile"] = serde_json::json!({
            "executor": "CLAUDE_CODE"
        });
        json["version"] = Value::from(8);
    }

    if json
        .get("version")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(8)
        < 9
    {
        if let Some(obj) = json.as_object_mut() {
            obj.remove("workspace_dir");
        }
        json["version"] = Value::from(9);
    }

    if json
        .get("version")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(9)
        < 10
    {
        if json.get("editor").is_none() {
            json["editor"] = serde_json::to_value(EditorConfig::default())
                .unwrap_or_else(|_| serde_json::json!({}));
        }
        json["version"] = Value::from(10);
    }

    if json
        .get("version")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(10)
        < 11
    {
        if let Some(editor) = json.get_mut("editor").and_then(Value::as_object_mut) {
            if editor.get("theme").is_none() {
                editor.insert(
                    "theme".into(),
                    serde_json::to_value(AppTheme::default()).unwrap(),
                );
            }
        }
        json["version"] = Value::from(11);
    }

    if json
        .get("version")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(11)
        < 12
    {
        if let Some(editor) = json.get_mut("editor").and_then(Value::as_object_mut) {
            if let Some(theme) = editor
                .get("theme")
                .and_then(Value::as_str)
                .map(String::from)
            {
                match theme.as_str() {
                    "light_contrast" => {
                        editor.insert("theme".into(), Value::from("light"));
                    }
                    "dark_contrast" => {
                        editor.insert("theme".into(), Value::from("dark"));
                    }
                    _ => {}
                }
            }
        }
        json["version"] = Value::from(12);
    }

    if json
        .get("version")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(12)
        < 13
    {
        json["version"] = Value::from(13);
    }

    if json
        .get("version")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(13)
        < 14
    {
        json["version"] = Value::from(14);
    }

    if json
        .get("version")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(14)
        < 15
    {
        // merge_commit_template defaults to None via serde; no data migration needed
        json["version"] = Value::from(15);
    }

    if json
        .get("version")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(15)
        < 16
    {
        // Move the app theme out of the editor config into its own
        // appearance domain. Preserve any explicit user choice.
        if json.get("appearance").is_none() {
            let theme = json
                .get("editor")
                .and_then(|editor| editor.get("theme"))
                .and_then(Value::as_str)
                .map(String::from)
                .unwrap_or_else(|| "light".to_string());
            json["appearance"] = serde_json::json!({ "theme": theme });
        }
        if let Some(editor) = json.get_mut("editor").and_then(Value::as_object_mut) {
            editor.remove("theme");
        }
        json["version"] = Value::from(16);
    }

    if json
        .get("version")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(16)
        < 17
    {
        json["version"] = Value::from(17);
    }

    if json
        .get("version")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(17)
        < 18
    {
        if json.get("notifications").is_none() {
            json["notifications"] = serde_json::to_value(NotificationConfig::default())
                .unwrap_or_else(|_| serde_json::json!({}));
        }
        json["version"] = Value::from(18);
    }

    if json
        .get("version")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(18)
        < 19
    {
        json["version"] = Value::from(19);
    }

    if json
        .get("version")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(19)
        < 20
    {
        if let Some(obj) = json.as_object_mut() {
            obj.remove("terminal");
            obj.remove("claude_code_execution_mode");
        }
        json["version"] = Value::from(20);
    }

    if json.get("language").is_none() {
        json["language"] = serde_json::json!(LanguagePreference::default());
    }

    if let Some(obj) = json.as_object_mut() {
        obj.remove("onboarding_acknowledged");
    }
    if json.get("show_hidden_entries").is_none() {
        json["show_hidden_entries"] = Value::Bool(false);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use server_contract::BaseCodingAgent;
    use tempfile::tempdir;

    #[test]
    fn a_load_during_saves_never_reads_a_partial_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("chro.json");
        let service = ConfigService::new(&path);
        service.save(Config::default()).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writers: Vec<_> = (0..2)
            .map(|_| {
                let service = ConfigService::new(&path);
                let stop = std::sync::Arc::clone(&stop);
                std::thread::spawn(move || {
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        service.save(Config::default()).unwrap();
                    }
                })
            })
            .collect();
        for _ in 0..500 {
            service.load().expect("a complete file");
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        for writer in writers {
            writer.join().unwrap();
        }
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name != "chro.json")
            .collect();
        assert!(leftovers.is_empty(), "temporary files left: {leftovers:?}");
    }

    #[cfg(unix)]
    #[test]
    fn saving_preserves_config_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.json");
        let service = ConfigService::new(&path);
        service.save(Config::default()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        service.save(service.load().unwrap()).unwrap();
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }

    #[test]
    fn unknown_top_level_and_legacy_telemetry_fields_survive_save() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.json");
        let service = ConfigService::new(&path);
        let mut original = serde_json::to_value(Config::default()).unwrap();
        original["future_client"] = serde_json::json!({"enabled": true, "nested": [1, "two"]});
        original["analytics_enabled"] = Value::Bool(false);
        original["telemetry_id"] = Value::String("existing-installation".into());
        original["mobile_pairing"] = serde_json::json!({"custom_addresses": ["https://example.test"], "selected_custom_address": null});
        fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
        let mut config = service.load().unwrap();
        config.show_hidden_entries = true;
        service.save(config).unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        for key in [
            "future_client",
            "analytics_enabled",
            "telemetry_id",
            "mobile_pairing",
        ] {
            assert_eq!(saved[key], original[key], "preserve {key}");
        }
        assert_eq!(saved["show_hidden_entries"], Value::Bool(true));
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("chro.json");
        let service = ConfigService::new(&path);
        let config = Config {
            ..Config::default()
        };
        service.save(config.clone()).unwrap();
        let loaded = service.load().unwrap();
        assert_eq!(
            loaded.executor_profile.executor,
            config.executor_profile.executor
        );
        assert_eq!(loaded.language, LanguagePreference::En);
    }

    #[test]
    fn migration_adds_executor_profile() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("chro.json");
        fs::write(
            &path,
            serde_json::json!({
                "version": 1,
                "analytics_enabled": true
            })
            .to_string(),
        )
        .unwrap();

        let service = ConfigService::new(&path);
        let config = service.load().unwrap();
        assert_eq!(config.version, CURRENT_VERSION);
        assert_eq!(
            config.executor_profile.executor,
            BaseCodingAgent::ClaudeCode
        );
        assert_eq!(config.language, LanguagePreference::default());
    }

    #[test]
    fn agent_launch_args_roundtrip_and_default_to_empty() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("chro.json");
        let service = ConfigService::new(&path);

        service.save(Config::default()).unwrap();
        let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert!(
            raw.get("agent_launch_args").is_none(),
            "empty map is not written"
        );
        assert!(service.load().unwrap().agent_launch_args.is_empty());

        let mut config = Config::default();
        config.agent_launch_args.insert(
            BaseCodingAgent::ClaudeCode,
            "--append-system-prompt \"Ask first.\"".to_string(),
        );
        service.save(config).unwrap();
        assert_eq!(
            service
                .load()
                .unwrap()
                .agent_launch_args
                .get(&BaseCodingAgent::ClaudeCode)
                .map(String::as_str),
            Some("--append-system-prompt \"Ask first.\"")
        );
    }

    #[test]
    fn archived_worktree_limit_defaults_to_100_gb_and_zero_means_no_limit() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("chro.json");
        let mut existing = serde_json::to_value(Config::default()).unwrap();
        existing
            .as_object_mut()
            .unwrap()
            .remove("archived_worktree_limit_gb");
        fs::write(&path, serde_json::to_vec(&existing).unwrap()).unwrap();
        let service = ConfigService::new(&path);

        let mut config = service.load().unwrap();
        assert_eq!(config.archived_worktree_limit_gb, 100);
        assert_eq!(
            config.archived_worktree_limit_bytes(),
            Some(100 * 1024 * 1024 * 1024)
        );

        config.archived_worktree_limit_gb = 0;
        service.save(config).unwrap();
        let config = service.load().unwrap();
        assert_eq!(config.archived_worktree_limit_gb, 0);
        assert_eq!(config.archived_worktree_limit_bytes(), None);
    }

    #[test]
    fn auto_archive_after_merge_is_off_until_turned_on() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("chro.json");
        let mut existing = serde_json::to_value(Config::default()).unwrap();
        existing
            .as_object_mut()
            .unwrap()
            .remove("auto_archive_after_merge");
        fs::write(&path, serde_json::to_vec(&existing).unwrap()).unwrap();
        let service = ConfigService::new(&path);

        let mut config = service.load().unwrap();
        assert!(!config.auto_archive_after_merge);

        config.auto_archive_after_merge = true;
        service.save(config).unwrap();
        assert!(service.load().unwrap().auto_archive_after_merge);
    }

    #[test]
    fn default_path_missing_returns_default() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("missing.json");
        let service = ConfigService::new(&path);
        assert_eq!(service.path(), path);
        let config = service.load().unwrap();
        assert_eq!(config.version, CURRENT_VERSION);
        assert_eq!(config.language, LanguagePreference::default());
    }

    #[test]
    fn stored_accent_survives_saving_another_appearance_field() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("chro.json");
        fs::write(
            &path,
            serde_json::json!({
                "version": CURRENT_VERSION,
                "created_at": "2024-01-01T00:00:00Z",
                "updated_at": "2024-01-01T00:00:00Z",
                "executor_profile": { "executor": "CLAUDE_CODE" },
                "analytics_enabled": false,
                "telemetry_id": "test-telemetry-id",
                "language": "en",
                "show_hidden_entries": false,
                "appearance": { "theme": "light", "accent": "#7c3aed" }
            })
            .to_string(),
        )
        .unwrap();

        let service = ConfigService::new(&path);
        let mut config = service.load().unwrap();
        config.appearance.theme = AppTheme::Dark;
        service.save(config).unwrap();

        let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            saved["appearance"],
            serde_json::json!({ "theme": "dark", "accent": "#7c3aed" })
        );
    }

    #[test]
    fn appearance_with_only_a_theme_loads_without_retained_keys() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("chro.json");
        fs::write(
            &path,
            serde_json::json!({
                "version": CURRENT_VERSION,
                "created_at": "2024-01-01T00:00:00Z",
                "updated_at": "2024-01-01T00:00:00Z",
                "executor_profile": { "executor": "CLAUDE_CODE" },
                "analytics_enabled": false,
                "telemetry_id": "test-telemetry-id",
                "language": "en",
                "show_hidden_entries": false,
                "appearance": { "theme": "dark" }
            })
            .to_string(),
        )
        .unwrap();

        let service = ConfigService::new(&path);
        let config = service.load().unwrap();
        assert_eq!(config.appearance.theme, AppTheme::Dark);
        assert!(config.appearance.retained.is_empty());
    }

    #[test]
    fn merge_commit_template_renders_optional_descriptions() {
        for (case, description, expected) in [
            ("absent", None, "Title task-id short||"),
            ("empty", Some(""), "Title task-id short||"),
            (
                "present",
                Some("Details"),
                "Title task-id short|Details|\n\nDetails",
            ),
        ] {
            assert_eq!(
                render_merge_commit_template(
                    "{{title}} {{task_id}} {{task_short_id}}|{{description}}|{{description_block}}",
                    "Title",
                    "task-id",
                    "short",
                    description
                ),
                expected,
                "{case}"
            );
        }
    }

    #[test]
    fn migration_removes_retired_fields() {
        for (name, original, removed) in [
            (
                "migration_removes_legacy_onboarding_flag",
                serde_json::json!({
                    "version": CURRENT_VERSION,
                    "created_at": "2024-01-01T00:00:00Z",
                    "updated_at": "2024-01-01T00:00:00Z",
                    "executor_profile": { "executor": "CLAUDE_CODE" },
                    "analytics_enabled": false,
                    "telemetry_id": "test-telemetry-id",
                    "language": "ja",
                    "onboarding_acknowledged": true,
                    "show_hidden_entries": false,
                    "editor": {
                        "font_size": 15,
                        "font_family": null,
                        "line_height": 1.6,
                        "show_line_numbers": false,
                        "line_wrapping": true,
                        "tab_size": 4,
                        "indent_with_spaces": true,
                        "vim_mode": false,
                        "theme": "light"
                    }
                }),
                &["onboarding_acknowledged"][..],
            ),
            (
                "migration_removes_workspace_dir",
                serde_json::json!({
                    "version": 8,
                    "created_at": "2024-01-01T00:00:00Z",
                    "updated_at": "2024-01-01T00:00:00Z",
                    "executor_profile": { "executor": "CLAUDE_CODE" },
                    "analytics_enabled": false,
                    "language": "ja",
                    "workspace_dir": "/some/old/path",
                    "show_hidden_entries": false
                }),
                &["workspace_dir"][..],
            ),
            (
                "migration_removes_retired_execution_fields",
                serde_json::json!({
                    "version": 18,
                    "created_at": "2024-01-01T00:00:00Z",
                    "updated_at": "2024-01-01T00:00:00Z",
                    "executor_profile": { "executor": "CLAUDE_CODE" },
                    "analytics_enabled": false,
                    "telemetry_id": "test-telemetry-id",
                    "language": "en",
                    "show_hidden_entries": false,
                    "terminal": {
                        "font_family": null,
                        "font_size": 13,
                        "line_height": 1.2
                    },
                    "claude_code_execution_mode": "legacy"
                }),
                &["terminal", "claude_code_execution_mode"][..],
            ),
        ] {
            let dir = tempdir().unwrap();
            let path = dir.path().join("chro.json");
            fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
            let service = ConfigService::new(&path);
            let config = service
                .load()
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(config.version, CURRENT_VERSION, "{name}");
            service
                .save(config)
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            for key in removed {
                assert!(
                    saved.get(*key).is_none(),
                    "{name}: retired {key} survived save"
                );
            }
        }
    }
}
