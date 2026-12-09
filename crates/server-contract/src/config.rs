use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;

use serde::{de::Error as _, Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LanguagePreference {
    En,
    Ja,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AppTheme {
    Light,
    Dark,
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppearanceConfig {
    #[serde(default = "default_app_theme")]
    pub theme: AppTheme,
}

const fn default_app_theme() -> AppTheme {
    AppTheme::System
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EditorConfig {
    #[serde(default = "default_font_size")]
    pub font_size: u8,
    #[serde(default)]
    pub font_family: Option<String>,
    #[serde(default = "default_line_height")]
    pub line_height: f32,
    #[serde(default)]
    pub show_line_numbers: bool,
    #[serde(default = "default_true")]
    pub line_wrapping: bool,
    #[serde(default = "default_tab_size")]
    pub tab_size: u8,
    #[serde(default = "default_true")]
    pub indent_with_spaces: bool,
    #[serde(default)]
    pub vim_mode: bool,
}

impl Default for EditorConfig {
    fn default() -> Self {
        Self {
            font_size: default_font_size(),
            font_family: None,
            line_height: default_line_height(),
            show_line_numbers: false,
            line_wrapping: true,
            tab_size: default_tab_size(),
            indent_with_spaces: true,
            vim_mode: false,
        }
    }
}

const fn default_font_size() -> u8 {
    15
}
const fn default_line_height() -> f32 {
    1.6
}
const fn default_tab_size() -> u8 {
    4
}
const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotificationConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub on_task_complete: bool,
    #[serde(default = "default_true")]
    pub on_input_needed: bool,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreferencesEnvelope {
    pub preferences: PreferencesPayload,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreferencesPayload {
    pub language: LanguagePreference,
    pub show_hidden_entries: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdatePreferencesRequest {
    pub language: LanguagePreference,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_hidden_entries: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EditorConfigEnvelope {
    pub editor: EditorConfig,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct UpdateEditorConfigRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_family: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_height: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_line_numbers: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_wrapping: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_size: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indent_with_spaces: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vim_mode: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppearanceConfigEnvelope {
    pub appearance: AppearanceConfig,
}

fn double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Some(Option::deserialize(deserializer)?))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateAppearanceConfigRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<AppTheme>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotificationConfigEnvelope {
    pub notifications: NotificationConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateNotificationConfigRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_task_complete: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_input_needed: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MergeSettingsEnvelope {
    pub merge_commit_template: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateMergeSettingsRequest {
    pub merge_commit_template: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum ReasoningEffort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    Ultra,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum SpeedMode {
    Standard,
    Fast,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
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

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct AppendPrompt(pub Option<String>);

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CmdOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_command_override: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_params: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<HashMap<String, String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxMode {
    Auto,
    ReadOnly,
    WorkspaceWrite,
    DangerFullAccess,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum AskForApproval {
    UnlessTrusted,
    OnFailure,
    OnRequest,
    Never,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ReasoningSummary {
    Auto,
    Concise,
    Detailed,
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ReasoningSummaryFormat {
    None,
    Experimental,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClaudeCode {
    #[serde(default)]
    pub append_prompt: AppendPrompt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<SpeedMode>,
    #[serde(flatten)]
    pub cmd: CmdOverrides,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CodexConfig {
    #[serde(default)]
    pub append_prompt: AppendPrompt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<SandboxMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_for_approval: Option<AskForApproval>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oss: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_reasoning_effort: Option<ReasoningEffort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_reasoning_summary: Option<ReasoningSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_reasoning_summary_format: Option<ReasoningSummaryFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_instructions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_apply_patch_tool: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub developer_instructions: Option<String>,
    #[serde(flatten)]
    pub cmd: CmdOverrides,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ThinkingLevel {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PiConfig {
    #[serde(default)]
    pub append_prompt: AppendPrompt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<ThinkingLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub append_system_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approvals: Option<bool>,
    #[serde(flatten)]
    pub cmd: CmdOverrides,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GeminiConfig {
    #[serde(default)]
    pub append_prompt: AppendPrompt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(flatten)]
    pub cmd: CmdOverrides,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GrokConfig {
    #[serde(default)]
    pub append_prompt: AppendPrompt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    #[serde(flatten)]
    pub cmd: CmdOverrides,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HermesConfig {
    #[serde(default)]
    pub append_prompt: AppendPrompt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approvals: Option<bool>,
    #[serde(flatten)]
    pub cmd: CmdOverrides,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CodingAgent {
    ClaudeCode(ClaudeCode),
    Codex(CodexConfig),
    Pi(PiConfig),
    Gemini(GeminiConfig),
    Grok(GrokConfig),
    Antigravity(GeminiConfig),
    Hermes(HermesConfig),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExecutorConfig {
    #[serde(flatten)]
    pub configurations: HashMap<String, CodingAgent>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExecutorConfigs {
    pub executors: HashMap<BaseCodingAgent, ExecutorConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExecutorProfileEnvelope {
    pub profile: ExecutorProfileId,
    pub profiles: ExecutorConfigs,
}

/// A partial update of the default executor profile. Each double option
/// distinguishes "leave unchanged" (`None`) from "reset" (`Some(None)`).
/// Switching to another executor drops the previous executor's model and
/// reasoning level on the server.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateExecutorProfileRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor: Option<BaseCodingAgent>,
    #[serde(
        default,
        deserialize_with = "double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub variant: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub model: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub reasoning_effort: Option<Option<ReasoningEffort>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpConfigQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor: Option<BaseCodingAgent>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpConfigPayload {
    pub servers: Map<String, Value>,
    pub servers_path: Vec<String>,
    pub template: Value,
    pub is_toml_config: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpConfigResponse {
    pub config_path: String,
    pub exists: bool,
    pub mcp_config: McpConfigPayload,
    pub servers_count: usize,
    pub parse_error: Option<String>,
    pub raw_content: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SaveMcpConfigRequest {
    pub servers: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor: Option<BaseCodingAgent>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpConfigSaveResponse {
    pub config_path: String,
    pub mcp_config: McpConfigPayload,
    pub servers_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckMcpStatusQuery {
    pub executor: Option<BaseCodingAgent>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpServerStatus {
    pub name: String,
    pub command: String,
    pub connected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpStatusResult {
    pub ok: bool,
    pub servers: Vec<McpServerStatus>,
    pub error: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PiModelOption {
    pub value: String,
    pub label: String,
    pub provider: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PiCredentialInfo {
    pub provider: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PiCredentialMutationResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SetPiApiKeyRequest {
    pub provider: String,
    pub key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PiProviderQuery {
    pub provider: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExecutorInstallInfo {
    pub installed: bool,
    pub command: String,
    pub resolved_path: Option<String>,
    pub detected_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExecutorInstallStatusResult {
    pub claude_code: ExecutorInstallInfo,
    pub codex: ExecutorInstallInfo,
    pub pi: ExecutorInstallInfo,
    /// Defaulted so an older server that predates these agents still parses.
    #[serde(default)]
    pub gemini: ExecutorInstallInfo,
    #[serde(default)]
    pub grok: ExecutorInstallInfo,
    #[serde(default)]
    pub antigravity: ExecutorInstallInfo,
    #[serde(default)]
    pub hermes: ExecutorInstallInfo,
    pub git: ExecutorInstallInfo,
}

impl ExecutorInstallStatusResult {
    pub fn agent(&self, executor: BaseCodingAgent) -> &ExecutorInstallInfo {
        match executor {
            BaseCodingAgent::ClaudeCode => &self.claude_code,
            BaseCodingAgent::Codex => &self.codex,
            BaseCodingAgent::Pi => &self.pi,
            BaseCodingAgent::Gemini => &self.gemini,
            BaseCodingAgent::Grok => &self.grok,
            BaseCodingAgent::Antigravity => &self.antigravity,
            BaseCodingAgent::Hermes => &self.hermes,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UiStateEnvelope {
    /// Stable identity of the database served by this instance.
    #[serde(default)]
    pub database: String,
    pub ui_state: Map<String, Value>,
}

pub type UiStatePatch = Map<String, Value>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nullable_patch_fields_distinguish_missing_clear_and_set() {
        let missing: UpdateExecutorProfileRequest = serde_json::from_str("{}").unwrap();
        let clear: UpdateExecutorProfileRequest =
            serde_json::from_str(r#"{"variant":null,"model":null,"reasoning_effort":null}"#)
                .unwrap();
        let set: UpdateExecutorProfileRequest = serde_json::from_str(
            r#"{"variant":"PLAN","model":"gemini-4-carbon-high","reasoning_effort":"high"}"#,
        )
        .unwrap();
        assert_eq!(missing.variant, None);
        assert_eq!(missing.model, None);
        assert_eq!(missing.reasoning_effort, None);
        assert_eq!(clear.variant, Some(None));
        assert_eq!(clear.model, Some(None));
        assert_eq!(clear.reasoning_effort, Some(None));
        assert_eq!(set.variant, Some(Some("PLAN".into())));
        assert_eq!(set.model, Some(Some("gemini-4-carbon-high".into())));
        assert_eq!(set.reasoning_effort, Some(Some(ReasoningEffort::High)));
        assert_eq!(serde_json::to_string(&missing).unwrap(), "{}");
        assert_eq!(
            serde_json::to_string(&clear).unwrap(),
            r#"{"variant":null,"model":null,"reasoning_effort":null}"#
        );
    }

    #[test]
    fn base_coding_agent_round_trips_every_wire_tag() {
        for agent in BaseCodingAgent::ALL {
            let tag = agent.to_string();
            assert_eq!(BaseCodingAgent::from_str(&tag), Ok(agent));
            let json = serde_json::to_string(&agent).unwrap();
            assert_eq!(json, format!("\"{tag}\""));
            assert_eq!(
                serde_json::from_str::<BaseCodingAgent>(&json).unwrap(),
                agent
            );
        }
        assert_eq!(BaseCodingAgent::Gemini.cli_name(), "gemini");
        assert_eq!(BaseCodingAgent::Grok.cli_name(), "grok");
        for agent in BaseCodingAgent::ALL {
            assert_eq!(
                BaseCodingAgent::from_cli_name(agent.cli_name()),
                Some(agent)
            );
        }
        assert_eq!(BaseCodingAgent::from_cli_name("git"), None);
    }

    #[test]
    fn install_status_defaults_missing_agents_from_older_servers() {
        let status: ExecutorInstallStatusResult = serde_json::from_value(serde_json::json!({
            "claude_code": {"installed": true, "command": "claude", "resolved_path": null, "detected_version": null},
            "codex": {"installed": false, "command": "codex", "resolved_path": null, "detected_version": null},
            "pi": {"installed": false, "command": "pi", "resolved_path": null, "detected_version": null},
            "git": {"installed": true, "command": "git", "resolved_path": null, "detected_version": null}
        }))
        .unwrap();
        assert!(!status.agent(BaseCodingAgent::Gemini).installed);
        assert!(!status.agent(BaseCodingAgent::Grok).installed);
        assert!(!status.agent(BaseCodingAgent::Antigravity).installed);
        assert!(!status.agent(BaseCodingAgent::Hermes).installed);
        assert!(status.agent(BaseCodingAgent::ClaudeCode).installed);
    }

    #[test]
    fn executor_profiles_preserve_original_external_tags() {
        let profiles: ExecutorConfigs = serde_json::from_value(serde_json::json!({
            "executors": { "CODEX": { "DEFAULT": { "CODEX": { "sandbox": "danger-full-access" } } } }
        })).unwrap();
        let default = &profiles.executors[&BaseCodingAgent::Codex].configurations["DEFAULT"];
        assert!(matches!(default, CodingAgent::Codex(_)));
    }
}
