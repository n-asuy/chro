//! Stable agent identity and launch choices. No process, database or UI services.
use schemars::JsonSchema;
use serde::{de::Error as _, Deserialize, Deserializer, Serialize};
use std::{fmt, str::FromStr};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash, TS)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BaseCodingAgent {
    ClaudeCode,
    Codex,
    Pi,
    Gemini,
    Grok,
    Antigravity,
    Hermes,
}

impl BaseCodingAgent {
    /// Every agent the server can drive, in the order the UI lists them.
    pub const ALL: [Self; 7] = [
        Self::ClaudeCode,
        Self::Codex,
        Self::Pi,
        Self::Gemini,
        Self::Grok,
        Self::Antigravity,
        Self::Hermes,
    ];

    pub const CLI_NAMES: [&'static str; Self::ALL.len()] = {
        let mut names = [""; Self::ALL.len()];
        let mut index = 0;
        while index < Self::ALL.len() {
            names[index] = Self::ALL[index].cli_name();
            index += 1;
        }
        names
    };

    /// Name people see in the picker and in `chro agent list`.
    pub const fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::Pi => "Pi",
            Self::Gemini => "Gemini CLI",
            Self::Grok => "Grok CLI",
            Self::Antigravity => "Antigravity",
            Self::Hermes => "Hermes",
        }
    }

    /// Inverse of [`Self::cli_name`].
    pub fn from_cli_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|agent| agent.cli_name() == name)
    }

    /// Manifest name of the agent's CLI (`claude`, `codex`, `pi`, `gemini`,
    /// `grok`), as reported by the CLI status route and used as a stable
    /// machine-readable id in control identifiers.
    pub const fn cli_name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::Codex => "codex",
            Self::Pi => "pi",
            Self::Gemini => "gemini",
            Self::Grok => "grok",
            Self::Antigravity => "antigravity",
            Self::Hermes => "hermes",
        }
    }
}

impl fmt::Display for BaseCodingAgent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::ClaudeCode => "CLAUDE_CODE",
            Self::Codex => "CODEX",
            Self::Pi => "PI",
            Self::Gemini => "GEMINI",
            Self::Grok => "GROK",
            Self::Antigravity => "ANTIGRAVITY",
            Self::Hermes => "HERMES",
        })
    }
}

impl FromStr for BaseCodingAgent {
    type Err = ();
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "CLAUDE_CODE" => Ok(Self::ClaudeCode),
            "CODEX" => Ok(Self::Codex),
            "PI" => Ok(Self::Pi),
            "GEMINI" => Ok(Self::Gemini),
            "GROK" => Ok(Self::Grok),
            "ANTIGRAVITY" => Ok(Self::Antigravity),
            "HERMES" => Ok(Self::Hermes),
            _ => Err(()),
        }
    }
}

fn deserialize_profile_agent<'de, D>(deserializer: D) -> Result<BaseCodingAgent, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    let normalized = raw.replace('-', "_").to_ascii_uppercase();
    BaseCodingAgent::from_str(&normalized).map_err(|()| {
        D::Error::custom(format!(
            "unknown executor '{raw}' (normalized to '{normalized}')"
        ))
    })
}

#[derive(
    Debug,
    Clone,
    Serialize,
    Deserialize,
    PartialEq,
    Eq,
    Hash,
    TS,
    JsonSchema,
    strum_macros::AsRefStr,
)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum ReasoningEffort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    Ultra,
    Persistent,
}

#[derive(
    Debug,
    Clone,
    Copy,
    Serialize,
    Deserialize,
    PartialEq,
    Eq,
    Hash,
    TS,
    JsonSchema,
    strum_macros::AsRefStr,
)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum SpeedMode {
    Standard,
    Fast,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, TS)]
pub struct ExecutorProfileId {
    #[serde(alias = "profile", deserialize_with = "deserialize_profile_agent")]
    pub executor: BaseCodingAgent,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<SpeedMode>,
}

impl ExecutorProfileId {
    /// Create a new executor profile ID with default variant
    pub fn new(executor: BaseCodingAgent) -> Self {
        Self {
            executor,
            variant: None,
            model: None,
            reasoning_effort: None,
            speed: None,
        }
    }
}

impl std::fmt::Display for ExecutorProfileId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.variant {
            Some(variant) => write!(f, "{}:{}", self.executor, variant),
            None => write!(f, "{}", self.executor),
        }
    }
}

impl Default for ExecutorProfileId {
    fn default() -> Self {
        Self::new(BaseCodingAgent::ClaudeCode)
    }
}
