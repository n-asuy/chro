//! Settings addressed by name, for `chro settings`: each key's type, bounds
//! and help, and how it reads and writes [`Config`]. The app's settings
//! screens apply the same bounds through the constants and normalizers here,
//! so a value is valid from one client exactly when it is from the other.
//!
//! Left out on purpose: secrets (`github_token`), state other clients own
//! (`ui_state`, `mobile_pairing`), and what changes how agents run on this
//! machine (`agent_launch_args`, `question_tool_disabled`). An agent that
//! could rewrite those could lift its own restrictions for later turns.

use std::ops::RangeInclusive;

use serde_json::{json, Value};
use thiserror::Error;

use crate::{AppTheme, Config, LanguagePreference, DEFAULT_MERGE_COMMIT_TEMPLATE};

pub const FONT_SIZES: RangeInclusive<u8> = 12..=32;
pub const LINE_HEIGHTS: RangeInclusive<f32> = 1.0..=2.5;
pub const TAB_SIZES: [u8; 2] = [2, 4];

/// An accent seed as lowercase `#rrggbb`, from 3- or 6-digit hex with a
/// leading `#`; `None` for anything else.
pub fn normalize_accent(raw: &str) -> Option<String> {
    let hex = raw.trim().strip_prefix('#')?;
    let expanded = match hex.len() {
        3 => hex.chars().flat_map(|c| [c, c]).collect::<String>(),
        6 => hex.to_string(),
        _ => return None,
    };
    expanded
        .chars()
        .all(|c| c.is_ascii_hexdigit())
        .then(|| format!("#{}", expanded.to_lowercase()))
}

/// The merge commit template to store: `None` (the default) for blank text
/// or text equal to the default.
pub fn normalize_merge_template(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    (!trimmed.is_empty() && trimmed != DEFAULT_MERGE_COMMIT_TEMPLATE).then(|| trimmed.to_string())
}

/// What values a setting takes.
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Bool,
    Integer {
        min: i64,
        max: i64,
    },
    Number {
        min: f64,
        max: f64,
    },
    Choice(&'static [&'static str]),
    /// Free text; a `nullable` setting can be unset.
    Text {
        nullable: bool,
    },
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SettingError {
    #[error("no setting is named '{0}'; `chro settings list` shows them all")]
    Unknown(String),
    #[error("{key} takes {expected}, not '{given}'")]
    Invalid {
        key: &'static str,
        expected: String,
        given: String,
    },
}

type Get = fn(&Config) -> Value;
/// `None` restores the default.
type Set = fn(&mut Config, Option<&str>) -> Result<(), String>;

pub struct Setting {
    pub key: &'static str,
    pub kind: Kind,
    pub help: &'static str,
    get: Get,
    set: Set,
}

impl Setting {
    pub fn value(&self, config: &Config) -> Value {
        (self.get)(config)
    }

    pub fn default_value(&self) -> Value {
        let mut config = Config::default();
        (self.set)(&mut config, None).expect("every setting can be reset");
        (self.get)(&config)
    }

    /// Store `raw` as typed by a person, or the default for `None`.
    pub fn apply(&self, config: &mut Config, raw: Option<&str>) -> Result<(), SettingError> {
        (self.set)(config, raw.map(str::trim)).map_err(|expected| SettingError::Invalid {
            key: self.key,
            expected,
            given: raw.unwrap_or_default().to_string(),
        })
    }
}

pub fn find(key: &str) -> Result<&'static Setting, SettingError> {
    SETTINGS
        .iter()
        .find(|setting| setting.key == key)
        .ok_or_else(|| SettingError::Unknown(key.to_string()))
}

fn boolean(raw: &str) -> Result<bool, String> {
    match raw.to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" | "1" => Ok(true),
        "false" | "off" | "no" | "0" => Ok(false),
        _ => Err("true or false".into()),
    }
}

fn integer<T: TryFrom<i64> + Copy>(raw: &str, range: RangeInclusive<i64>) -> Result<T, String> {
    let expected = || format!("a whole number from {} to {}", range.start(), range.end());
    let value: i64 = raw.parse().map_err(|_| expected())?;
    if !range.contains(&value) {
        return Err(expected());
    }
    T::try_from(value).map_err(|_| expected())
}

fn choice<T: serde::de::DeserializeOwned>(raw: &str, choices: &[&str]) -> Result<T, String> {
    let expected = || format!("one of {}", choices.join(", "));
    let lower = raw.to_ascii_lowercase();
    if !choices.contains(&lower.as_str()) {
        return Err(expected());
    }
    serde_json::from_value(Value::String(lower)).map_err(|_| expected())
}

macro_rules! flag {
    ($key:literal, $help:literal, $($field:ident).+, $default:expr) => {
        Setting {
            key: $key,
            kind: Kind::Bool,
            help: $help,
            get: |config| json!(config.$($field).+),
            set: |config, raw| {
                config.$($field).+ = match raw {
                    Some(raw) => boolean(raw)?,
                    None => $default,
                };
                Ok(())
            },
        }
    };
}

/// `--agent` names, in `BaseCodingAgent::ALL` order (a test keeps them equal).
const AGENTS: &[&str] = &[
    "claude",
    "codex",
    "pi",
    "gemini",
    "grok",
    "antigravity",
    "hermes",
];

/// The executor crate's agent named by its `--agent` name.
fn agent(name: &str) -> Option<executors::BaseCodingAgent> {
    let wire = server_contract::BaseCodingAgent::from_cli_name(name)?;
    serde_json::from_value(serde_json::to_value(wire).ok()?).ok()
}

const EFFORTS: &[&str] = &["default", "low", "medium", "high", "xhigh", "max", "ultra"];
const THEMES: &[&str] = &["system", "light", "dark"];
const LANGUAGES: &[&str] = &["en", "ja"];
const TAB_SIZE_CHOICES: &[&str] = &["2", "4"];

pub static SETTINGS: &[Setting] = &[
    Setting {
        key: "agent.default",
        kind: Kind::Choice(AGENTS),
        help: "Agent a new session runs with when none is named, as the composer's picker sets it",
        get: |config| {
            let wire: Option<server_contract::BaseCodingAgent> =
                serde_json::to_value(config.executor_profile.executor)
                    .ok()
                    .and_then(|value| serde_json::from_value(value).ok());
            json!(wire.map(server_contract::BaseCodingAgent::cli_name))
        },
        set: |config, raw| {
            let executor = match raw {
                Some(raw) => {
                    let name = raw.to_ascii_lowercase();
                    agent(&name).ok_or_else(|| format!("one of {}", AGENTS.join(", ")))?
                }
                None => executors::ExecutorProfileId::default().executor,
            };
            // Like the composer: a new default agent starts from its default
            // variant, model and effort, since overrides are per agent.
            if config.executor_profile.executor != executor || raw.is_none() {
                config.executor_profile = executors::ExecutorProfileId::new(executor);
            } else {
                config.executor_profile.variant = None;
            }
            Ok(())
        },
    },
    Setting {
        key: "agent.default_model",
        kind: Kind::Text { nullable: true },
        help: "Default model id for the default agent; unset uses the agent's own default",
        get: |config| json!(config.executor_profile.model),
        set: |config, raw| {
            config.executor_profile.model = raw
                .filter(|raw| !raw.is_empty() && !raw.eq_ignore_ascii_case("default"))
                .map(str::to_string);
            Ok(())
        },
    },
    Setting {
        key: "agent.default_effort",
        kind: Kind::Choice(EFFORTS),
        help: "Default reasoning effort for the default agent; 'default' uses the model's own",
        get: |config| match &config.executor_profile.reasoning_effort {
            Some(effort) => serde_json::to_value(effort).unwrap_or_else(|_| json!("default")),
            None => json!("default"),
        },
        set: |config, raw| {
            config.executor_profile.reasoning_effort = match raw {
                None => None,
                Some(raw) if raw.is_empty() || raw.eq_ignore_ascii_case("default") => None,
                Some(raw) => Some(choice(raw, EFFORTS)?),
            };
            Ok(())
        },
    },
    Setting {
        key: "language",
        kind: Kind::Choice(LANGUAGES),
        help: "Language of the app's screens",
        get: |config| json!(config.language),
        set: |config, raw| {
            config.language = match raw {
                Some(raw) => choice(raw, LANGUAGES)?,
                None => LanguagePreference::default(),
            };
            Ok(())
        },
    },
    flag!(
        "files.show_hidden",
        "Show dotfiles in Files and Search",
        show_hidden_entries,
        false
    ),
    Setting {
        key: "appearance.theme",
        kind: Kind::Choice(THEMES),
        help: "Light, dark, or follow the system",
        get: |config| json!(config.appearance.theme),
        set: |config, raw| {
            config.appearance.theme = match raw {
                Some(raw) => choice(raw, THEMES)?,
                None => AppTheme::default(),
            };
            Ok(())
        },
    },
    Setting {
        key: "appearance.accent",
        kind: Kind::Text { nullable: true },
        help: "Accent color as #rrggbb; unset uses the theme's own",
        get: |config| {
            config
                .appearance
                .retained
                .get("accent")
                .cloned()
                .unwrap_or(Value::Null)
        },
        set: |config, raw| {
            let accent = match raw {
                Some(raw) => {
                    Some(normalize_accent(raw).ok_or("a color such as #3b82f6 or #38f")?)
                }
                None => None,
            };
            config
                .appearance
                .retained
                .insert("accent".into(), json!(accent));
            Ok(())
        },
    },
    Setting {
        key: "editor.font_size",
        kind: Kind::Integer {
            min: *FONT_SIZES.start() as i64,
            max: *FONT_SIZES.end() as i64,
        },
        help: "Editor font size in points",
        get: |config| json!(config.editor.font_size),
        set: |config, raw| {
            config.editor.font_size = match raw {
                Some(raw) => integer(
                    raw,
                    i64::from(*FONT_SIZES.start())..=i64::from(*FONT_SIZES.end()),
                )?,
                None => crate::EditorConfig::default().font_size,
            };
            Ok(())
        },
    },
    Setting {
        key: "editor.font_family",
        kind: Kind::Text { nullable: true },
        help: "Editor font family; unset uses the app's monospace font",
        get: |config| json!(config.editor.font_family),
        set: |config, raw| {
            config.editor.font_family = raw.filter(|raw| !raw.is_empty()).map(str::to_string);
            Ok(())
        },
    },
    Setting {
        key: "editor.line_height",
        kind: Kind::Number {
            min: *LINE_HEIGHTS.start() as f64,
            max: *LINE_HEIGHTS.end() as f64,
        },
        help: "Editor line height, as a multiple of the font size",
        // As written: widening the f32 would print 1.6 as 1.600000023841858.
        get: |config| {
            json!(config
                .editor
                .line_height
                .to_string()
                .parse::<f64>()
                .unwrap_or_default())
        },
        set: |config, raw| {
            config.editor.line_height = match raw {
                Some(raw) => raw
                    .parse::<f32>()
                    .ok()
                    .filter(|value| LINE_HEIGHTS.contains(value))
                    .ok_or_else(|| {
                        format!(
                            "a number from {} to {}",
                            LINE_HEIGHTS.start(),
                            LINE_HEIGHTS.end()
                        )
                    })?,
                None => crate::EditorConfig::default().line_height,
            };
            Ok(())
        },
    },
    flag!(
        "editor.line_numbers",
        "Show line numbers in the editor",
        editor.show_line_numbers,
        false
    ),
    flag!(
        "editor.line_wrapping",
        "Wrap long lines in the editor",
        editor.line_wrapping,
        true
    ),
    Setting {
        key: "editor.tab_size",
        kind: Kind::Choice(TAB_SIZE_CHOICES),
        help: "Spaces per indentation level",
        get: |config| json!(config.editor.tab_size),
        set: |config, raw| {
            config.editor.tab_size = match raw {
                Some(raw) => raw
                    .parse::<u8>()
                    .ok()
                    .filter(|size| TAB_SIZES.contains(size))
                    .ok_or("2 or 4")?,
                None => crate::EditorConfig::default().tab_size,
            };
            Ok(())
        },
    },
    flag!(
        "editor.indent_with_spaces",
        "Indent with spaces instead of tabs",
        editor.indent_with_spaces,
        true
    ),
    flag!(
        "editor.vim_mode",
        "Vim key bindings in the editor",
        editor.vim_mode,
        false
    ),
    flag!(
        "notifications.enabled",
        "Show desktop notifications at all",
        notifications.enabled,
        true
    ),
    flag!(
        "notifications.on_task_complete",
        "Notify when a session's turn ends",
        notifications.on_task_complete,
        true
    ),
    flag!(
        "notifications.on_input_needed",
        "Notify when a session waits for an answer",
        notifications.on_input_needed,
        true
    ),
    Setting {
        key: "merge.commit_template",
        kind: Kind::Text { nullable: true },
        help: "Message of chro's merge commits; {{title}}, {{task_short_id}} and {{description_block}} are filled in",
        get: |config| {
            json!(config
                .merge_commit_template
                .as_deref()
                .unwrap_or(DEFAULT_MERGE_COMMIT_TEMPLATE))
        },
        set: |config, raw| {
            config.merge_commit_template = normalize_merge_template(raw);
            Ok(())
        },
    },
    flag!(
        "merge.archive_after",
        "Archive a session, and remove its worktree, as soon as its work merges",
        auto_archive_after_merge,
        false
    ),
    Setting {
        key: "worktrees.archived_limit_gb",
        kind: Kind::Integer {
            min: 0,
            max: u32::MAX as i64,
        },
        help: "Disk the worktrees of archived sessions may use before the oldest lose theirs; 0 keeps them all",
        get: |config| json!(config.archived_worktree_limit_gb),
        set: |config, raw| {
            config.archived_worktree_limit_gb = match raw {
                Some(raw) => integer(raw, 0..=i64::from(u32::MAX))?,
                None => crate::DEFAULT_ARCHIVED_WORKTREE_LIMIT_GB,
            };
            Ok(())
        },
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_unique_and_every_setting_resets_to_a_value_of_its_kind() {
        let mut keys: Vec<_> = SETTINGS.iter().map(|s| s.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), SETTINGS.len());
        for setting in SETTINGS {
            let default = setting.default_value();
            match setting.kind {
                Kind::Bool => assert!(default.is_boolean(), "{}", setting.key),
                Kind::Integer { min, max } => {
                    let n = default.as_i64().unwrap();
                    assert!((min..=max).contains(&n), "{}", setting.key);
                }
                Kind::Number { min, max } => {
                    let n = default.as_f64().unwrap();
                    assert!(n >= min && n <= max, "{}", setting.key);
                }
                Kind::Choice(choices) => {
                    let text = match &default {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    };
                    assert!(choices.contains(&text.as_str()), "{}", setting.key);
                }
                Kind::Text { nullable } => {
                    assert!(default.is_string() || (nullable && default.is_null()))
                }
            }
        }
    }

    #[test]
    fn values_are_parsed_as_typed_and_bounds_hold() {
        let mut config = Config::default();
        find("editor.font_size")
            .unwrap()
            .apply(&mut config, Some("18"))
            .unwrap();
        assert_eq!(config.editor.font_size, 18);
        let too_big = find("editor.font_size")
            .unwrap()
            .apply(&mut config, Some("99"))
            .unwrap_err();
        assert!(too_big.to_string().contains("12 to 32"), "{too_big}");
        assert_eq!(
            config.editor.font_size, 18,
            "a refused value changes nothing"
        );

        find("appearance.theme")
            .unwrap()
            .apply(&mut config, Some("Dark"))
            .unwrap();
        assert_eq!(config.appearance.theme, AppTheme::Dark);
        find("notifications.enabled")
            .unwrap()
            .apply(&mut config, Some("off"))
            .unwrap();
        assert!(!config.notifications.enabled);
        find("appearance.accent")
            .unwrap()
            .apply(&mut config, Some("#ABC"))
            .unwrap();
        assert_eq!(
            find("appearance.accent").unwrap().value(&config),
            json!("#aabbcc")
        );
        assert_eq!(
            find("editor.line_height").unwrap().value(&config),
            json!(1.6)
        );
        assert!(find("editor.tab_size")
            .unwrap()
            .apply(&mut config, Some("3"))
            .is_err());
    }

    #[test]
    fn unset_restores_the_default_and_unknown_keys_are_named() {
        let mut config = Config::default();
        let template = find("merge.commit_template").unwrap();
        template.apply(&mut config, Some("{{title}}")).unwrap();
        assert_eq!(config.merge_commit_template.as_deref(), Some("{{title}}"));
        template.apply(&mut config, None).unwrap();
        assert_eq!(config.merge_commit_template, None);
        assert_eq!(
            template.value(&config),
            json!(DEFAULT_MERGE_COMMIT_TEMPLATE)
        );
        assert_eq!(
            find("github_token").err(),
            Some(SettingError::Unknown("github_token".into()))
        );
    }

    #[test]
    fn the_default_agent_is_named_as_agent_takes_it() {
        assert_eq!(
            AGENTS.to_vec(),
            server_contract::BaseCodingAgent::ALL.map(server_contract::BaseCodingAgent::cli_name)
        );
        let setting = find("agent.default").unwrap();
        let mut config = Config::default();
        config.executor_profile.variant = Some("PLAN".into());
        setting.apply(&mut config, Some("Codex")).unwrap();
        assert_eq!(
            config.executor_profile.executor,
            executors::BaseCodingAgent::Codex
        );
        assert_eq!(config.executor_profile.variant, None);
        assert_eq!(setting.value(&config), json!("codex"));
        assert!(setting.apply(&mut config, Some("gpt")).is_err());
        for name in AGENTS {
            assert!(agent(name).is_some(), "{name}");
        }

        let model = find("agent.default_model").unwrap();
        let effort = find("agent.default_effort").unwrap();
        model.apply(&mut config, Some("gpt-5.6-terra")).unwrap();
        effort.apply(&mut config, Some("Xhigh")).unwrap();
        assert_eq!(
            config.executor_profile.model.as_deref(),
            Some("gpt-5.6-terra")
        );
        assert_eq!(effort.value(&config), json!("xhigh"));

        // Switching the default agent clears per-agent model and effort overrides.
        setting.apply(&mut config, Some("antigravity")).unwrap();
        assert_eq!(
            config.executor_profile.executor,
            executors::BaseCodingAgent::Antigravity
        );
        assert_eq!(config.executor_profile.model, None);
        assert_eq!(config.executor_profile.reasoning_effort, None);
        assert_eq!(effort.value(&config), json!("default"));
    }

    #[test]
    fn accents_normalize_or_are_refused() {
        assert_eq!(normalize_accent("#ABC").as_deref(), Some("#aabbcc"));
        assert_eq!(normalize_accent(" #12aB9f ").as_deref(), Some("#12ab9f"));
        assert_eq!(normalize_accent("12ab9f"), None);
        assert_eq!(normalize_accent("#12ab9"), None);
        assert_eq!(normalize_accent("#ggg"), None);
    }
}
