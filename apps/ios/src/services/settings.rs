//! The settings the phone shares with the desktop, and the ones it keeps for
//! itself (settings-panel.tsx, lib/preferences-client.ts, lib/mcp-config-client.ts,
//! lib/executor-client.ts). Theme, the editor's font size and notifications
//! stay on the phone (`DeviceSettings`); the rest is the desktop's.
//!
//! Every save shows its value at once. When the answer is lost (a deadline, a
//! dropped connection) the value is read again before the save is reported
//! as failed, so the pane shows what the computer actually has.
use super::model::{outcome_unknown, Observed};
use super::ui_state::nests_delegations;
use super::{run_on, Client};
use crate::api::ApiError;
use crate::store::Defaults;
use mobile_link::client::RawRequest;
use mobile_link::routes;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use server_contract::{
    BaseCodingAgent, LanguagePreference, SaveMcpConfigRequest, UpdateEditorConfigRequest,
    UpdateExecutorProfileRequest, UpdateMergeSettingsRequest, UpdatePreferencesRequest,
    UpdateQuestionToolRequest,
};
use std::collections::BTreeSet;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

/// The Settings panes the phone offers (Developer works on the desktop's own
/// folders and stays there).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsPane {
    General,
    Appearance,
    Workspace,
    Editor,
    Notifications,
    Mcp,
    Agents,
}

impl SettingsPane {
    pub const ALL: [Self; 7] = [
        Self::General,
        Self::Appearance,
        Self::Workspace,
        Self::Editor,
        Self::Notifications,
        Self::Mcp,
        Self::Agents,
    ];

    /// The `-ChroSettingsPane` value.
    pub fn id(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Appearance => "appearance",
            Self::Workspace => "workspace",
            Self::Editor => "editor",
            Self::Notifications => "notifications",
            Self::Mcp => "mcp",
            Self::Agents => "agents",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|pane| pane.id() == id)
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Workspace => "Workspace",
            Self::Editor => "Editor",
            Self::Notifications => "Notifications",
            Self::Mcp => "MCP",
            Self::Agents => "Agents",
        }
    }

    /// The line under the pane heading, when the pane has one.
    pub fn description(self) -> Option<&'static str> {
        match self {
            Self::General | Self::Workspace => None,
            Self::Appearance => Some("Customize how the application looks across the app."),
            Self::Editor => Some("Customize the markdown editor appearance and behavior."),
            Self::Notifications => Some("Desktop notifications for background activity."),
            Self::Mcp => Some("Configure Model Context Protocol servers to extend coding agent capabilities with custom tools and resources."),
            Self::Agents => Some("Choose the agents that run and extend your tasks."),
        }
    }
}

/// The phone's theme choice (`chro.appearance.theme`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeChoice {
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    /// The order the option list shows.
    pub const ORDER: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub fn id(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ORDER.into_iter().find(|t| t.id() == id)
    }
}

/// The Editor pane's options (use-editor-settings.ts).
pub mod editor_choices {
    pub const FONT_SIZES: [u32; 11] = [12, 13, 14, 15, 16, 18, 20, 22, 24, 28, 32];
    pub const LINE_HEIGHTS: [f64; 9] = [1.0, 1.2, 1.4, 1.5, 1.6, 1.8, 2.0, 2.2, 2.5];
    pub const DEFAULT_FONT_SIZE: u32 = 15;
    pub const DEFAULT_LINE_HEIGHT: f64 = 1.6;

    pub fn font_size_label(size: u32) -> String {
        format!("{size}px")
    }

    pub fn line_height_label(value: f64) -> String {
        format!("{value:.1}")
    }
}

/// The settings each phone keeps for itself, in its UserDefaults under the
/// keys the app's earlier releases wrote, so an update keeps them. Numbers and
/// switches are written as strings, which UserDefaults reads back as numbers
/// and booleans.
#[derive(Clone)]
pub struct DeviceSettings {
    defaults: Arc<dyn Defaults>,
}

impl DeviceSettings {
    pub const THEME: &'static str = "chro.appearance.theme";
    pub const EDITOR_FONT_SIZE: &'static str = "chro.editor.fontSize";
    pub const NOTIFICATIONS_ENABLED: &'static str = "chro.notifications.enabled";
    pub const NOTIFY_ON_TASK_COMPLETE: &'static str = "chro.notifications.onTaskComplete";
    pub const NOTIFY_ON_INPUT_NEEDED: &'static str = "chro.notifications.onInputNeeded";

    pub fn new(defaults: Arc<dyn Defaults>) -> Self {
        Self { defaults }
    }

    pub fn theme(&self) -> ThemeChoice {
        self.defaults
            .string(Self::THEME)
            .and_then(|id| ThemeChoice::from_id(&id))
            .unwrap_or(ThemeChoice::System)
    }

    pub fn set_theme(&self, theme: ThemeChoice) {
        self.defaults.set_string(Self::THEME, Some(theme.id()));
    }

    pub fn editor_font_size(&self) -> u32 {
        self.defaults
            .string(Self::EDITOR_FONT_SIZE)
            .and_then(|s| s.parse().ok())
            .unwrap_or(editor_choices::DEFAULT_FONT_SIZE)
    }

    pub fn set_editor_font_size(&self, size: u32) {
        self.defaults
            .set_string(Self::EDITOR_FONT_SIZE, Some(&size.to_string()));
    }

    /// A switch that is on until turned off.
    pub fn switch(&self, key: &str) -> bool {
        match self.defaults.string(key).as_deref() {
            Some("0" | "false" | "NO") => false,
            Some(_) | None => true,
        }
    }

    pub fn set_switch(&self, key: &str, on: bool) {
        self.defaults
            .set_string(key, Some(if on { "1" } else { "0" }));
    }
}

/// The merge commit message template (use-merge-settings.ts).
pub mod merge_template {
    pub const DEFAULT: &str = "{{title}} (chro {{task_short_id}}){{description_block}}";

    /// What PUT /rpc/preferences/merge stores: `None` restores the default.
    pub fn stored_value(text: &str) -> Option<String> {
        let trimmed = text.trim();
        (!trimmed.is_empty() && trimmed != DEFAULT).then(|| trimmed.to_owned())
    }
}

/// The accent the desktop uses when none is chosen.
pub const DEFAULT_ACCENT: &str = "#0c6cbe";

/// `/rpc/preferences`: what the desktop's General and Workspace panes edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedPreferences {
    pub language: Language,
    pub show_hidden_entries: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    En,
    Ja,
}

impl Language {
    pub fn id(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Ja => "ja",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::Ja => "日本語",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        [Self::En, Self::Ja].into_iter().find(|l| l.id() == id)
    }

    fn wire(self) -> LanguagePreference {
        match self {
            Self::En => LanguagePreference::En,
            Self::Ja => LanguagePreference::Ja,
        }
    }
}

/// `/rpc/executor/question-tool`: which agents may ask multiple-choice questions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionToolSettings {
    /// Agents that have a question tool chro can turn off.
    pub agents: BTreeSet<String>,
    /// Agents whose question tool is off.
    pub disabled: BTreeSet<String>,
}

impl QuestionToolSettings {
    fn from_wire(wire: server_contract::QuestionToolEnvelope) -> Self {
        Self {
            agents: wire.question_tool_agents.into_iter().collect(),
            disabled: wire.question_tool_disabled.into_iter().collect(),
        }
    }

    /// `None` for an agent without a question tool.
    pub fn is_on(&self, agent: BaseCodingAgent) -> Option<bool> {
        let key = agent.to_string();
        self.agents
            .contains(&key)
            .then(|| !self.disabled.contains(&key))
    }

    pub fn setting(&self, agent: BaseCodingAgent, on: bool) -> Self {
        let mut next = self.clone();
        if on {
            next.disabled.remove(&agent.to_string());
        } else {
            next.disabled.insert(agent.to_string());
        }
        next
    }
}

/// Where an agent's config file keeps its MCP servers (mcp-strategy.ts:
/// `servers_path` and the `template` the servers sit in).
#[derive(Clone, Debug, PartialEq)]
pub struct McpConfigShape {
    pub servers_path: Vec<String>,
    pub template: Value,
}

/// Why an MCP configuration cannot be saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpProblem {
    Syntax,
    MissingPath(String),
    ServersNotObject,
}

impl McpProblem {
    pub fn message(&self) -> String {
        match self {
            Self::Syntax => "The configuration JSON contains a syntax error.".into(),
            Self::MissingPath(path) => format!("Missing required field at path: {path}"),
            Self::ServersNotObject => "Servers configuration must be an object".into(),
        }
    }
}

impl McpConfigShape {
    /// The editor's document: the template with the servers set at the path.
    pub fn full_config(&self, servers: &Value) -> Value {
        fn set(value: &Value, path: &[String], container: &Value) -> Value {
            let Some((key, rest)) = path.split_first() else {
                return value.clone();
            };
            let mut members = container.as_object().cloned().unwrap_or_default();
            let inner = members
                .get(key)
                .cloned()
                .unwrap_or_else(|| Value::Object(Map::new()));
            members.insert(key.clone(), set(value, rest, &inner));
            Value::Object(members)
        }
        if self.servers_path.is_empty() {
            return self.template.clone();
        }
        set(servers, &self.servers_path, &self.template)
    }

    /// `validateFullConfig` after parsing the editor text.
    pub fn validate(&self, text: &str) -> Option<McpProblem> {
        match serde_json::from_str::<Value>(text) {
            Ok(value) => self.problem(&value),
            Err(_) => Some(McpProblem::Syntax),
        }
    }

    /// `extractServersForApi`: the servers object to save.
    pub fn servers_from_text(&self, text: &str) -> Result<Value, McpProblem> {
        let value: Value = serde_json::from_str(text).map_err(|_| McpProblem::Syntax)?;
        if let Some(problem) = self.problem(&value) {
            return Err(problem);
        }
        Ok(self.servers_path.iter().fold(value, |current, key| {
            current.get(key).cloned().unwrap_or(Value::Null)
        }))
    }

    fn problem(&self, value: &Value) -> Option<McpProblem> {
        let mut current = value;
        for key in &self.servers_path {
            let Some(members) = current.as_object() else {
                return Some(McpProblem::MissingPath(self.servers_path.join(".")));
            };
            current = members.get(key).unwrap_or(&Value::Null);
        }
        (!current.is_object()).then_some(McpProblem::ServersNotObject)
    }
}

/// `JSON.stringify(value, null, 2)` with sorted keys, as the server's maps serialize.
pub fn pretty_json(value: &Value) -> String {
    fn write(value: &Value, indent: &str, out: &mut String) {
        let inner = format!("{indent}  ");
        match value {
            Value::Array(items) if !items.is_empty() => {
                out.push_str("[\n");
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(",\n");
                    }
                    out.push_str(&inner);
                    write(item, &inner, out);
                }
                out.push('\n');
                out.push_str(indent);
                out.push(']');
            }
            Value::Object(members) if !members.is_empty() => {
                let mut keys: Vec<_> = members.keys().collect();
                keys.sort();
                out.push_str("{\n");
                for (i, key) in keys.into_iter().enumerate() {
                    if i > 0 {
                        out.push_str(",\n");
                    }
                    out.push_str(&inner);
                    out.push_str(&Value::String(key.clone()).to_string());
                    out.push_str(": ");
                    write(&members[key], &inner, out);
                }
                out.push('\n');
                out.push_str(indent);
                out.push('}');
            }
            Value::Array(_) => out.push_str("[]"),
            Value::Object(_) => out.push_str("{}"),
            scalar => out.push_str(&scalar.to_string()),
        }
    }
    let mut out = String::new();
    write(value, "", &mut out);
    out
}

/// MCP credentials the computer hides from a paired phone: a hidden value, or
/// the hidden part of a string, reads as `PLACEHOLDER`. The computer puts a
/// hidden value back only where the phone kept its string exactly as it was,
/// at its place or moved within the same object or array of the same server.
pub mod hidden_values {
    use serde_json::Value;

    pub const PLACEHOLDER: &str = "__chro_hidden__";

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Step {
        Key(String),
        Index(usize),
    }

    /// The computer's refusal for the first server whose edited servers hold a
    /// placeholder it could not put back; `None` otherwise.
    pub fn problem(edited: &Value, loaded: &Value) -> Option<String> {
        let servers = edited.as_object()?;
        let empty = serde_json::Map::new();
        let originals = loaded.as_object().unwrap_or(&empty);
        let mut names: Vec<_> = servers.keys().collect();
        names.sort();
        for name in names {
            let kept = originals.get(name).map(hidden).unwrap_or_default();
            let restorable = hidden(&servers[name]).iter().all(|(path, text)| {
                kept.iter().any(|(kept_path, kept_text)| {
                    kept_text == text
                        && (kept_path == path
                            || (kept_path.len() == path.len()
                                && kept_path[..kept_path.len() - 1] == path[..path.len() - 1]))
                })
            });
            if !restorable {
                return Some(format!("MCP server \"{name}\" holds a hidden value that no longer matches the computer's configuration; edit hidden values on the computer, or replace the whole value"));
            }
        }
        None
    }

    fn hidden(value: &Value) -> Vec<(Vec<Step>, String)> {
        fn walk(value: &Value, path: Vec<Step>, found: &mut Vec<(Vec<Step>, String)>) {
            match value {
                Value::String(text) if text.contains(PLACEHOLDER) => {
                    found.push((path, text.clone()))
                }
                Value::Array(items) => {
                    for (i, item) in items.iter().enumerate() {
                        let mut next = path.clone();
                        next.push(Step::Index(i));
                        walk(item, next, found);
                    }
                }
                Value::Object(members) => {
                    for (key, item) in members {
                        let mut next = path.clone();
                        next.push(Step::Key(key.clone()));
                        walk(item, next, found);
                    }
                }
                _ => {}
            }
        }
        let mut found = Vec::new();
        walk(value, Vec::new(), &mut found);
        found
    }
}

/// `/rpc/mcp-config?executor=`: one agent's MCP configuration file.
#[derive(Clone, Debug, PartialEq)]
pub struct McpConfigFile {
    /// Where saving writes, as the desktop shows it.
    pub config_path: String,
    pub shape: McpConfigShape,
    pub servers: Value,
    /// Codex keeps TOML; the editor shows a JSON view of it.
    pub is_toml: bool,
    /// The file exists but could not be read as configuration.
    pub parse_error: Option<String>,
}

impl McpConfigFile {
    /// The editor's text: the full config, two-space JSON.
    pub fn editor_text(&self) -> String {
        pretty_json(&self.shape.full_config(&self.servers))
    }

    /// Why `text` cannot be saved: invalid JSON or shape (the desktop's
    /// checks), or a hidden credential edited around; `None` when it can.
    pub fn problem(&self, text: &str) -> Option<String> {
        if let Some(problem) = self.shape.validate(text) {
            return Some(problem.message());
        }
        let edited = self.shape.servers_from_text(text).ok()?;
        hidden_values::problem(&edited, &self.servers)
    }
}

/// `/rpc/executor/mcp-status?executor=`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpStatus {
    pub ok: bool,
    pub servers: Vec<server_contract::McpServerStatus>,
    pub message: Option<String>,
}

impl McpStatus {
    /// Agents whose connections the desktop can check.
    pub fn is_supported(agent: BaseCodingAgent) -> bool {
        matches!(
            agent,
            BaseCodingAgent::ClaudeCode
                | BaseCodingAgent::Codex
                | BaseCodingAgent::Gemini
                | BaseCodingAgent::Grok
                | BaseCodingAgent::Antigravity
        )
    }
}

/// The desktop's settings routes.
#[derive(Clone)]
pub struct SettingsService {
    client: Client,
}

impl SettingsService {
    pub fn new(client: Client) -> Self {
        Self { client }
    }

    async fn get<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        request: RawRequest,
    ) -> Result<T, ApiError> {
        self.client.json(request).await
    }

    pub async fn preferences(&self) -> Result<SharedPreferences, ApiError> {
        let wire: server_contract::PreferencesEnvelope = self
            .get(RawRequest::route(&routes::PREFERENCES, &[]))
            .await?;
        Ok(shared(wire.preferences))
    }

    pub async fn save_preferences(
        &self,
        next: SharedPreferences,
    ) -> Result<SharedPreferences, ApiError> {
        let body = UpdatePreferencesRequest {
            language: next.language.wire(),
            show_hidden_entries: Some(next.show_hidden_entries),
        };
        let wire: server_contract::PreferencesEnvelope = self
            .get(RawRequest::route(&routes::PREFERENCES_UPDATE, &[]).body(&body))
            .await?;
        Ok(shared(wire.preferences))
    }

    pub async fn merge_template(&self) -> Result<String, ApiError> {
        let wire: server_contract::MergeSettingsEnvelope = self
            .get(RawRequest::route(&routes::PREFERENCES_MERGE, &[]))
            .await?;
        Ok(wire.merge_commit_template)
    }

    /// `None` restores the default; returns the effective template.
    pub async fn save_merge_template(&self, stored: Option<String>) -> Result<String, ApiError> {
        let wire: server_contract::MergeSettingsEnvelope = self
            .get(
                RawRequest::route(&routes::PREFERENCES_MERGE_UPDATE, &[]).body(
                    &UpdateMergeSettingsRequest {
                        merge_commit_template: stored,
                    },
                ),
            )
            .await?;
        Ok(wire.merge_commit_template)
    }

    pub async fn editor_line_height(&self) -> Result<f64, ApiError> {
        let wire: server_contract::EditorConfigEnvelope = self
            .get(RawRequest::route(&routes::PREFERENCES_EDITOR, &[]))
            .await?;
        Ok(round_line_height(wire.editor.line_height))
    }

    pub async fn save_editor_line_height(&self, value: f64) -> Result<f64, ApiError> {
        let wire: server_contract::EditorConfigEnvelope = self
            .get(
                RawRequest::route(&routes::PREFERENCES_EDITOR_UPDATE, &[]).body(
                    &UpdateEditorConfigRequest {
                        line_height: Some(value as f32),
                        ..Default::default()
                    },
                ),
            )
            .await?;
        Ok(round_line_height(wire.editor.line_height))
    }

    /// `None` is the default accent.
    pub async fn accent(&self) -> Result<Option<String>, ApiError> {
        let wire: AppearanceWire = self
            .get(RawRequest::route(&routes::PREFERENCES_APPEARANCE, &[]))
            .await?;
        Ok(wire.appearance.accent)
    }

    /// `None` sends `accent: null`, which restores the default accent.
    pub async fn save_accent(&self, hex: Option<String>) -> Result<Option<String>, ApiError> {
        let wire: AppearanceWire = self
            .get(
                RawRequest::route(&routes::PREFERENCES_APPEARANCE_UPDATE, &[])
                    .body(&AccentUpdate { accent: hex }),
            )
            .await?;
        Ok(wire.appearance.accent)
    }

    /// The session list's `workspace-layout:nest-delegations:v1`; on unless the desktop stored a choice.
    pub async fn nest_delegations(&self) -> Result<bool, ApiError> {
        let wire: server_contract::UiStateEnvelope =
            self.get(RawRequest::route(&routes::UI_STATE, &[])).await?;
        Ok(nests_delegations(&wire.ui_state))
    }

    pub async fn set_nest_delegations(&self, on: bool) -> Result<(), ApiError> {
        let _: Value = self
            .get(
                RawRequest::route(&routes::UI_STATE_UPDATE, &[]).body(&Map::from_iter([(
                    NEST_DELEGATIONS_KEY.to_owned(),
                    Value::Bool(on),
                )])),
            )
            .await?;
        Ok(())
    }

    /// GET /rpc/executor/profile: the agent new sessions start with.
    pub async fn default_agent(&self) -> Result<BaseCodingAgent, ApiError> {
        #[derive(Deserialize)]
        struct Profile {
            executor: String,
        }
        #[derive(Deserialize)]
        struct Envelope {
            profile: Profile,
        }
        let wire: Envelope = self
            .get(RawRequest::route(&routes::EXECUTOR_PROFILE, &[]))
            .await?;
        wire.profile
            .executor
            .replace('-', "_")
            .to_ascii_uppercase()
            .parse()
            .map_err(|()| {
                ApiError::new(
                    server_contract::operator::ErrorCode::Internal,
                    format!("unknown agent {}", wire.profile.executor),
                )
            })
    }

    pub async fn set_default_agent(&self, agent: BaseCodingAgent) -> Result<(), ApiError> {
        let _: Value = self
            .get(
                RawRequest::route(&routes::EXECUTOR_PROFILE_UPDATE, &[]).body(
                    &UpdateExecutorProfileRequest {
                        executor: Some(agent),
                        ..Default::default()
                    },
                ),
            )
            .await?;
        Ok(())
    }

    /// `None` from a desktop that does not offer it to phones.
    pub async fn question_tool(&self) -> Result<Option<QuestionToolSettings>, ApiError> {
        let response = self
            .client
            .send(RawRequest::route(&routes::EXECUTOR_QUESTION_TOOL, &[]))
            .await;
        let response = match response {
            Err(error) if error.code.as_str() == "forbidden" => return Ok(None),
            other => other?,
        };
        if matches!(response.status(), 403 | 404) {
            return Ok(None);
        }
        super::decode_json::<server_contract::QuestionToolEnvelope>(response)
            .map(|wire| Some(QuestionToolSettings::from_wire(wire)))
    }

    /// Returns what the server stored; a refusal carries its code
    /// (`question_tool_flag`, `question_tool_unsupported`).
    pub async fn set_question_tool(
        &self,
        on: bool,
        agent: BaseCodingAgent,
    ) -> Result<QuestionToolSettings, QuestionToolFailure> {
        let response = self
            .client
            .send(
                RawRequest::route(&routes::EXECUTOR_QUESTION_TOOL_UPDATE, &[]).body(
                    &UpdateQuestionToolRequest {
                        executor: agent,
                        enabled: on,
                    },
                ),
            )
            .await
            .map_err(QuestionToolFailure::Call)?;
        if let mobile_link::client::RawResponse::Json { status, body } = &response {
            if (400..500).contains(status) {
                if let Some(code) = body.pointer("/error/code").and_then(Value::as_str) {
                    if code == "question_tool_flag" {
                        return Err(QuestionToolFailure::ManagedByArguments);
                    }
                }
            }
        }
        super::decode_json::<server_contract::QuestionToolEnvelope>(response)
            .map(QuestionToolSettings::from_wire)
            .map_err(QuestionToolFailure::Call)
    }

    pub async fn mcp_config(&self, agent: BaseCodingAgent) -> Result<McpConfigFile, ApiError> {
        let wire: server_contract::McpConfigResponse = self
            .get(RawRequest::route(&routes::MCP_CONFIG, &[]).query("executor", agent.to_string()))
            .await?;
        Ok(McpConfigFile {
            config_path: wire.config_path,
            shape: shape(&wire.mcp_config),
            servers: Value::Object(wire.mcp_config.servers),
            is_toml: wire.mcp_config.is_toml_config,
            parse_error: wire.parse_error,
        })
    }

    /// Returns the file as saved.
    pub async fn save_mcp_servers(
        &self,
        servers: Value,
        agent: BaseCodingAgent,
    ) -> Result<McpConfigFile, ApiError> {
        let request = RawRequest::route(&routes::MCP_CONFIG_UPDATE, &[])
            .query("executor", agent.to_string())
            .body(&SaveMcpConfigRequest {
                servers,
                executor: Some(agent),
            });
        let wire: server_contract::McpConfigSaveResponse = self.get(request).await?;
        Ok(McpConfigFile {
            config_path: wire.config_path,
            shape: shape(&wire.mcp_config),
            servers: Value::Object(wire.mcp_config.servers),
            is_toml: wire.mcp_config.is_toml_config,
            parse_error: None,
        })
    }

    pub async fn mcp_status(&self, agent: BaseCodingAgent) -> Result<McpStatus, ApiError> {
        let wire: server_contract::McpStatusResult = self
            .get(
                RawRequest::route(&routes::EXECUTOR_MCP_STATUS, &[])
                    .query("executor", agent.to_string()),
            )
            .await?;
        Ok(McpStatus {
            ok: wire.ok,
            servers: wire.servers,
            message: wire.message.or(wire.error),
        })
    }
}

/// The session list's nesting key in the shared UI state.
pub const NEST_DELEGATIONS_KEY: &str = "workspace-layout:nest-delegations:v1";

/// The appearance update the phone sends: only the accent, `null` restoring
/// the default. The desktop reads it beside the contract's `theme`.
#[derive(Serialize)]
struct AccentUpdate {
    accent: Option<String>,
}

#[derive(Deserialize)]
struct AppearanceWire {
    appearance: AccentWire,
}

#[derive(Deserialize)]
struct AccentWire {
    #[serde(default)]
    accent: Option<String>,
}

fn shared(wire: server_contract::PreferencesPayload) -> SharedPreferences {
    SharedPreferences {
        language: match wire.language {
            server_contract::LanguagePreference::Ja => Language::Ja,
            server_contract::LanguagePreference::En => Language::En,
        },
        show_hidden_entries: wire.show_hidden_entries,
    }
}

fn shape(config: &server_contract::McpConfigPayload) -> McpConfigShape {
    McpConfigShape {
        servers_path: config.servers_path.clone(),
        template: config.template.clone(),
    }
}

/// The server keeps an `f32`; the options are tenths.
fn round_line_height(value: f32) -> f64 {
    (f64::from(value) * 100.).round() / 100.
}

/// Why a question tool change did not land.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuestionToolFailure {
    /// The agent's launch arguments name the question tool.
    ManagedByArguments,
    Call(ApiError),
}

/// A save's progress, as a pane shows it.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum SaveState {
    #[default]
    Idle,
    Saving,
    Saved,
    Failed(String),
}

/// Everything the panes show, loaded per pane as it opens.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SettingsState {
    pub preferences: Option<SharedPreferences>,
    pub preferences_error: Option<String>,
    pub nest_delegations: Option<bool>,
    pub template_draft: String,
    pub saved_template: Option<String>,
    pub template_save: SaveState,
    pub accent: Option<String>,
    pub line_height: Option<f64>,
    pub default_agent: Option<BaseCodingAgent>,
    /// True while the default agent loads or saves.
    pub default_agent_busy: bool,
    pub default_agent_error: Option<String>,
    pub cli_status: Option<super::system::CliStatus>,
    pub cli_loading: bool,
    pub cli_error: bool,
    /// `None` while it loads, and for good on a desktop that does not offer it to phones.
    pub question_tool: Option<QuestionToolSettings>,
    pub question_tool_load_error: bool,
    /// The last refused change per agent.
    pub question_tool_errors: Vec<(BaseCodingAgent, String)>,
    pub mcp_target: Option<BaseCodingAgent>,
    mcp_target_chosen: bool,
    pub mcp_file: Option<McpConfigFile>,
    pub mcp_loading: bool,
    pub mcp_load_error: Option<String>,
    pub mcp_text: String,
    pub mcp_initial_text: String,
    pub mcp_validation: Option<String>,
    pub mcp_save: SaveState,
    pub mcp_status: Option<McpStatus>,
    pub mcp_status_loading: bool,
    pub mcp_status_error: Option<String>,
    /// When the connections were last checked (seconds since the Unix epoch).
    pub mcp_checked_at: Option<std::time::SystemTime>,
}

impl SettingsState {
    pub fn mcp_target(&self) -> BaseCodingAgent {
        self.mcp_target.unwrap_or(BaseCodingAgent::ClaudeCode)
    }

    pub fn mcp_dirty(&self) -> bool {
        self.mcp_text != self.mcp_initial_text
    }

    pub fn question_tool_error(&self, agent: BaseCodingAgent) -> Option<&str> {
        self.question_tool_errors
            .iter()
            .find(|(a, _)| *a == agent)
            .map(|(_, e)| e.as_str())
    }

    fn set_question_tool_error(&mut self, agent: BaseCodingAgent, error: Option<String>) {
        self.question_tool_errors.retain(|(a, _)| *a != agent);
        if let Some(error) = error {
            self.question_tool_errors.push((agent, error));
        }
    }
}

/// How long "Saved" shows beside the merge template.
pub const TEMPLATE_SAVED_FOR: Duration = Duration::from_millis(1500);
/// How long "Saved" shows on the MCP pane.
pub const MCP_SAVED_FOR: Duration = Duration::from_secs(2);

/// The state behind every Settings pane. It lives as long as the Settings
/// sheet, including while an option list replaces it. Every operation runs on
/// the link's runtime, so it may be awaited from any executor.
#[derive(Clone)]
pub struct SettingsModel {
    service: SettingsService,
    system: super::system::SystemService,
    state: Observed<SettingsState>,
    runtime: tokio::runtime::Handle,
}

/// The message a failed call shows.
fn message(error: &ApiError) -> String {
    error.message.clone()
}

impl SettingsModel {
    pub fn new(client: Client) -> Self {
        Self {
            service: SettingsService::new(client.clone()),
            system: super::system::SystemService::new(client.clone()),
            state: Observed::new(SettingsState::default()),
            runtime: client.runtime().clone(),
        }
    }

    pub fn state(&self) -> SettingsState {
        self.state.snapshot()
    }

    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.state.changes()
    }

    fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(Self) -> futures::future::BoxFuture<'static, T>,
    ) -> impl Future<Output = T> + 'static {
        run_on(&self.runtime, work(self.clone()))
    }

    /// After a save whose answer was lost, the value the computer actually has;
    /// `None` after any other failure.
    async fn reread<T, F: Future<Output = Result<T, ApiError>>>(
        error: &ApiError,
        read: impl FnOnce() -> F,
    ) -> Option<T> {
        if !outcome_unknown(error) {
            return None;
        }
        read().await.ok()
    }

    /// Loads what `pane` shows.
    pub fn load(&self, pane: SettingsPane) -> impl Future<Output = ()> + 'static {
        self.run(move |this| {
            Box::pin(async move {
                match pane {
                    SettingsPane::General | SettingsPane::Workspace => {
                        this.load_preferences().await;
                        if pane == SettingsPane::Workspace {
                            if this.state.read(|s| s.nest_delegations.is_none()) {
                                if let Ok(on) = this.service.nest_delegations().await {
                                    this.state.update(|s| s.nest_delegations = Some(on));
                                }
                            }
                            if this.state.read(|s| s.saved_template.is_none()) {
                                if let Ok(template) = this.service.merge_template().await {
                                    this.state.update(|s| {
                                        s.saved_template = Some(template.clone());
                                        s.template_draft = template;
                                    });
                                }
                            }
                        }
                    }
                    SettingsPane::Appearance => {
                        let accent = this.service.accent().await.ok().flatten();
                        this.state.update(|s| s.accent = accent);
                    }
                    SettingsPane::Editor => {
                        if this.state.read(|s| s.line_height.is_none()) {
                            let value = this
                                .service
                                .editor_line_height()
                                .await
                                .unwrap_or(editor_choices::DEFAULT_LINE_HEIGHT);
                            this.state.update(|s| s.line_height = Some(value));
                        }
                    }
                    SettingsPane::Notifications => {}
                    SettingsPane::Mcp => {
                        this.load_default_agent().await;
                        this.state.update(|s| {
                            if !s.mcp_target_chosen {
                                s.mcp_target = s.default_agent.or(s.mcp_target);
                            }
                        });
                        if this.state.read(|s| s.mcp_file.is_none()) {
                            this.load_mcp_now().await;
                        }
                    }
                    SettingsPane::Agents => {
                        futures::join!(
                            this.load_default_agent(),
                            this.load_question_tool(),
                            this.refresh_cli_now()
                        );
                    }
                }
            })
        })
    }

    async fn load_preferences(&self) {
        if self.state.read(|s| s.preferences.is_some()) {
            return;
        }
        let result = self.service.preferences().await;
        self.state.update(|s| match result {
            Ok(preferences) => {
                s.preferences = Some(preferences);
                s.preferences_error = None;
            }
            Err(error) => s.preferences_error = Some(message(&error)),
        });
    }

    pub fn set_language(&self, language: Language) -> impl Future<Output = ()> + 'static {
        self.run(move |this| {
            Box::pin(async move {
                let Some(mut next) = this.state.read(|s| s.preferences) else {
                    return;
                };
                if next.language == language {
                    return;
                }
                next.language = language;
                this.save_preferences(next).await;
            })
        })
    }

    pub fn set_show_hidden_entries(&self, on: bool) -> impl Future<Output = ()> + 'static {
        self.run(move |this| {
            Box::pin(async move {
                let Some(mut next) = this.state.read(|s| s.preferences) else {
                    return;
                };
                next.show_hidden_entries = on;
                this.save_preferences(next).await;
            })
        })
    }

    /// Optimistic, then the server's answer; a failure restores what was saved.
    async fn save_preferences(&self, next: SharedPreferences) {
        let previous = self.state.update(|s| s.preferences.replace(next));
        match self.service.save_preferences(next).await {
            Ok(saved) => self.state.update(|s| {
                s.preferences = Some(saved);
                s.preferences_error = None;
            }),
            Err(error) => {
                let actual = Self::reread(&error, || self.service.preferences()).await;
                self.state.update(|s| {
                    s.preferences = actual.or(previous);
                    s.preferences_error = (actual != Some(next)).then(|| message(&error));
                });
            }
        }
    }

    pub fn set_nest_delegations(&self, on: bool) -> impl Future<Output = ()> + 'static {
        self.run(move |this| {
            Box::pin(async move {
                let previous = this.state.update(|s| s.nest_delegations.replace(on));
                if let Err(error) = this.service.set_nest_delegations(on).await {
                    let actual = Self::reread(&error, || this.service.nest_delegations()).await;
                    this.state
                        .update(|s| s.nest_delegations = actual.or(previous));
                }
            })
        })
    }

    /// The field's edits, kept until the field loses focus.
    pub fn edit_template(&self, text: String) {
        self.state.update(|s| s.template_draft = text);
    }

    /// Saves the template when it changed (on leaving the field), then shows "Saved" for 1.5 s.
    pub fn commit_template(&self) -> impl Future<Output = ()> + 'static {
        self.run(|this| Box::pin(async move { this.commit_template_now().await }))
    }

    async fn commit_template_now(&self) {
        let (draft, saved) = self
            .state
            .read(|s| (s.template_draft.clone(), s.saved_template.clone()));
        if Some(&draft) == saved.as_ref() {
            return;
        }
        self.state.update(|s| s.template_save = SaveState::Saving);
        match self
            .service
            .save_merge_template(merge_template::stored_value(&draft))
            .await
        {
            Ok(_) => {
                self.state.update(|s| {
                    s.saved_template = Some(draft.clone());
                    s.template_save = SaveState::Saved;
                });
                tokio::time::sleep(TEMPLATE_SAVED_FOR).await;
                self.state.update(|s| {
                    if s.template_save == SaveState::Saved {
                        s.template_save = SaveState::Idle;
                    }
                });
            }
            Err(error) => {
                let actual = Self::reread(&error, || self.service.merge_template()).await;
                self.state.update(|s| match actual {
                    Some(actual) if actual == draft => {
                        s.saved_template = Some(actual);
                        s.template_save = SaveState::Saved;
                    }
                    _ => {
                        s.template_save = SaveState::Failed(if error.message.is_empty() {
                            "Failed to save".into()
                        } else {
                            message(&error)
                        })
                    }
                });
            }
        }
    }

    pub fn reset_template(&self) -> impl Future<Output = ()> + 'static {
        self.run(|this| {
            Box::pin(async move {
                this.state
                    .update(|s| s.template_draft = merge_template::DEFAULT.to_owned());
                this.commit_template_now().await;
            })
        })
    }

    pub fn set_accent(&self, hex: Option<String>) -> impl Future<Output = ()> + 'static {
        self.run(move |this| {
            Box::pin(async move {
                let previous = this
                    .state
                    .update(|s| std::mem::replace(&mut s.accent, hex.clone()));
                match this.service.save_accent(hex).await {
                    Ok(saved) => this.state.update(|s| s.accent = saved),
                    Err(error) => {
                        let actual = Self::reread(&error, || this.service.accent()).await;
                        this.state.update(|s| s.accent = actual.unwrap_or(previous));
                    }
                }
            })
        })
    }

    pub fn set_line_height(&self, value: f64) -> impl Future<Output = ()> + 'static {
        self.run(move |this| {
            Box::pin(async move {
                let previous = this.state.update(|s| s.line_height.replace(value));
                match this.service.save_editor_line_height(value).await {
                    Ok(saved) => this.state.update(|s| s.line_height = Some(saved)),
                    Err(error) => {
                        let actual =
                            Self::reread(&error, || this.service.editor_line_height()).await;
                        this.state.update(|s| s.line_height = actual.or(previous));
                    }
                }
            })
        })
    }

    async fn load_default_agent(&self) {
        let start = self.state.update(|s| {
            let start = s.default_agent.is_none() && !s.default_agent_busy;
            if start {
                s.default_agent_busy = true;
            }
            start
        });
        if !start {
            return;
        }
        let result = self.service.default_agent().await;
        self.state.update(|s| {
            s.default_agent_busy = false;
            match result {
                Ok(agent) => {
                    s.default_agent = Some(agent);
                    s.default_agent_error = None;
                }
                Err(error) => s.default_agent_error = Some(message(&error)),
            }
        });
    }

    /// Shown once the desktop has it: the buttons wait for the save, as on the desktop.
    pub fn set_default_agent(
        &self,
        agent: BaseCodingAgent,
    ) -> impl Future<Output = bool> + 'static {
        self.run(move |this| {
            Box::pin(async move {
                let start = this.state.update(|s| {
                    let start = s.default_agent != Some(agent) && !s.default_agent_busy;
                    if start {
                        s.default_agent_busy = true;
                        s.default_agent_error = None;
                    }
                    start
                });
                if !start {
                    return false;
                }
                let result = this.service.set_default_agent(agent).await;
                let failure = match result {
                    Ok(()) => None,
                    Err(error) => {
                        let actual = Self::reread(&error, || this.service.default_agent()).await;
                        Some((actual, error))
                    }
                };
                this.state.update(|s| {
                    s.default_agent_busy = false;
                    match failure {
                        None => s.default_agent = Some(agent),
                        Some((actual, error)) => {
                            s.default_agent = actual.or(s.default_agent);
                            s.default_agent_error =
                                (actual != Some(agent)).then(|| message(&error));
                        }
                    }
                    s.default_agent == Some(agent)
                })
            })
        })
    }

    async fn load_question_tool(&self) {
        let result = self.service.question_tool().await;
        self.state.update(|s| match result {
            Ok(settings) => {
                s.question_tool = settings;
                s.question_tool_load_error = false;
            }
            Err(_) => s.question_tool_load_error = true,
        });
    }

    /// Optimistic, then the server's answer; a failure restores what was saved.
    pub fn set_question_tool(
        &self,
        on: bool,
        agent: BaseCodingAgent,
    ) -> impl Future<Output = ()> + 'static {
        self.run(move |this| {
            Box::pin(async move {
                let previous = this.state.update(|s| {
                    let previous = s.question_tool.clone().filter(|q| q.is_on(agent) == Some(!on))?;
                    s.question_tool = Some(previous.setting(agent, on));
                    Some(previous)
                });
                let Some(previous) = previous else { return };
                match this.service.set_question_tool(on, agent).await {
                    Ok(saved) => this.state.update(|s| {
                        s.question_tool = Some(saved);
                        s.set_question_tool_error(agent, None);
                    }),
                    Err(failure) => {
                        let actual = match &failure {
                            QuestionToolFailure::Call(error) => {
                                Self::reread(error, || this.service.question_tool())
                                    .await
                                    .flatten()
                            }
                            QuestionToolFailure::ManagedByArguments => None,
                        };
                        let landed = actual.as_ref().and_then(|a| a.is_on(agent)) == Some(on);
                        this.state.update(|s| {
                            s.question_tool = Some(actual.unwrap_or(previous));
                            s.set_question_tool_error(
                                agent,
                                (!landed).then(|| {
                                    match failure {
                                        QuestionToolFailure::ManagedByArguments => "Turn questions on or off with the Ask questions switch above.",
                                        QuestionToolFailure::Call(_) => "Could not save the arguments.",
                                    }
                                    .to_owned()
                                }),
                            );
                        });
                    }
                }
            })
        })
    }

    /// The last probe's rows stay while the next one runs.
    pub fn refresh_cli(&self) -> impl Future<Output = ()> + 'static {
        self.run(|this| Box::pin(async move { this.refresh_cli_now().await }))
    }

    async fn refresh_cli_now(&self) {
        let start = self.state.update(|s| {
            let start = !s.cli_loading;
            if start {
                s.cli_loading = true;
                s.cli_error = false;
            }
            start
        });
        if !start {
            return;
        }
        let result = self.system.cli_status().await;
        self.state.update(|s| {
            s.cli_loading = false;
            match result {
                Ok(status) => s.cli_status = Some(status),
                Err(_) => s.cli_error = true,
            }
        });
    }

    pub fn select_mcp_target(&self, agent: BaseCodingAgent) -> impl Future<Output = ()> + 'static {
        self.run(move |this| {
            Box::pin(async move {
                let changed = this.state.update(|s| {
                    if s.mcp_target() == agent {
                        return false;
                    }
                    s.mcp_target_chosen = true;
                    s.mcp_target = Some(agent);
                    s.mcp_status = None;
                    s.mcp_status_error = None;
                    s.mcp_checked_at = None;
                    true
                });
                if changed {
                    this.load_mcp_now().await;
                }
            })
        })
    }

    /// Reads the file again; unsaved edits are discarded.
    pub fn load_mcp(&self) -> impl Future<Output = ()> + 'static {
        self.run(|this| Box::pin(async move { this.load_mcp_now().await }))
    }

    async fn load_mcp_now(&self) {
        let target = self.state.update(|s| {
            s.mcp_loading = true;
            s.mcp_load_error = None;
            s.mcp_save = SaveState::Idle;
            s.mcp_target()
        });
        let result = self.service.mcp_config(target).await;
        self.state.update(|s| {
            s.mcp_loading = false;
            match result {
                Ok(file) => {
                    let text = file.editor_text();
                    s.mcp_initial_text = text.clone();
                    s.mcp_text = text;
                    s.mcp_validation = file.parse_error.clone();
                    s.mcp_file = Some(file);
                }
                Err(error) => {
                    s.mcp_load_error = Some(if error.message.is_empty() {
                        "An error occurred while loading MCP settings.".into()
                    } else {
                        message(&error)
                    })
                }
            }
        });
    }

    /// The editor's text, checked as it changes.
    pub fn edit_mcp(&self, text: String) {
        self.state.update(|s| {
            if s.mcp_text == text {
                return;
            }
            s.mcp_validation = s.mcp_file.as_ref().and_then(|f| f.problem(&text));
            s.mcp_text = text;
        });
    }

    pub fn save_mcp(&self) -> impl Future<Output = ()> + 'static {
        self.run(|this| Box::pin(async move { this.save_mcp_now().await }))
    }

    async fn save_mcp_now(&self) {
        let Some((file, text, target)) = self.state.read(|s| {
            let file = s.mcp_file.clone()?;
            (s.mcp_dirty() && s.mcp_validation.is_none())
                .then(|| (file, s.mcp_text.clone(), s.mcp_target()))
        }) else {
            return;
        };
        let servers = match file.shape.servers_from_text(&text) {
            Ok(servers) => servers,
            Err(problem) => {
                self.state
                    .update(|s| s.mcp_save = SaveState::Failed(problem.message()));
                return;
            }
        };
        self.state.update(|s| s.mcp_save = SaveState::Saving);
        let adopt = |s: &mut SettingsState, saved: McpConfigFile| {
            let text = saved.editor_text();
            s.mcp_initial_text = text.clone();
            s.mcp_text = text;
            s.mcp_validation = None;
            s.mcp_file = Some(saved);
            s.mcp_save = SaveState::Saved;
        };
        match self.service.save_mcp_servers(servers.clone(), target).await {
            Ok(saved) => {
                self.state.update(|s| adopt(s, saved));
                tokio::time::sleep(MCP_SAVED_FOR).await;
                self.state.update(|s| {
                    if s.mcp_save == SaveState::Saved {
                        s.mcp_save = SaveState::Idle;
                    }
                });
            }
            Err(error) => {
                // Saved after all: show the file as the computer has it; else keep the edits.
                let actual = Self::reread(&error, || self.service.mcp_config(target)).await;
                self.state.update(|s| match actual {
                    Some(actual) if actual.servers == servers => adopt(s, actual),
                    _ => {
                        s.mcp_save = SaveState::Failed(if error.message.is_empty() {
                            "An error occurred while saving MCP settings.".into()
                        } else {
                            message(&error)
                        })
                    }
                });
            }
        }
    }

    pub fn check_mcp_status(&self) -> impl Future<Output = ()> + 'static {
        self.run(|this| {
            Box::pin(async move {
                let target = this.state.read(|s| s.mcp_target());
                if !McpStatus::is_supported(target) {
                    return;
                }
                this.state.update(|s| {
                    s.mcp_status_loading = true;
                    s.mcp_status_error = None;
                });
                let result = this.service.mcp_status(target).await;
                this.state.update(|s| {
                    s.mcp_status_loading = false;
                    match result {
                        Ok(status) if status.ok => s.mcp_status = Some(status),
                        Ok(status) => {
                            s.mcp_status_error =
                                Some(status.message.unwrap_or_else(|| {
                                    "Failed to check connection status.".into()
                                }));
                            s.mcp_status = Some(McpStatus {
                                ok: false,
                                servers: Vec::new(),
                                message: None,
                            });
                        }
                        Err(error) => {
                            s.mcp_status = None;
                            s.mcp_status_error = Some(if error.message.is_empty() {
                                "Failed to check connection status.".into()
                            } else {
                                message(&error)
                            });
                        }
                    }
                    s.mcp_checked_at = Some(std::time::SystemTime::now());
                });
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemoryDefaults;
    use mobile_link::client::testing::{default_answer, ok, Answer, FakeDesk, Received};
    use serde_json::json;
    use std::sync::Mutex;

    async fn client(desk: &FakeDesk) -> Client {
        let link = desk.link(&desk.offer().device_token);
        link.start();
        Client::new(link, tokio::runtime::Handle::current())
    }

    fn answer(r: &Received, status: u16, body: Value) -> Vec<Answer> {
        vec![ok(&r.id, json!({"status": status, "body": body}))]
    }

    fn is(r: &Received, method: &str, path: &str) -> bool {
        r.method == "request" && r.params["method"] == method && r.params["path"] == path
    }

    /// A desktop that keeps preferences, the template and the line height, and
    /// can apply a write and then lose its answer.
    struct Desk {
        desk: FakeDesk,
        stored: Arc<Mutex<Value>>,
        lose_next_answer: Arc<Mutex<bool>>,
        refuse_next: Arc<Mutex<bool>>,
    }

    fn settings_desk() -> Desk {
        let desk = FakeDesk::new();
        let stored = Arc::new(Mutex::new(json!({
            "language": "en", "show_hidden_entries": false,
            "template": "{{title}}", "line_height": 1.6, "accent": null, "nest": null,
        })));
        let lose = Arc::new(Mutex::new(false));
        let refuse = Arc::new(Mutex::new(false));
        let (s, l, f) = (stored.clone(), lose.clone(), refuse.clone());
        desk.answer(move |r| {
            let mut st = s.lock().unwrap();
            let body = &r.params["body"];
            let writes = r.params["method"] == "PUT";
            if writes && std::mem::take(&mut *f.lock().unwrap()) {
                return answer(r, 500, json!({"message": "disk full"}));
            }
            if is(r, "PUT", "/rpc/preferences") {
                st["language"] = body["language"].clone();
                st["show_hidden_entries"] = body["show_hidden_entries"].clone();
            } else if is(r, "PUT", "/rpc/preferences/merge") {
                st["template"] = body["merge_commit_template"].clone();
            } else if is(r, "PUT", "/rpc/preferences/editor") {
                st["line_height"] = body["line_height"].clone();
            } else if is(r, "PUT", "/rpc/ui-state") {
                st["nest"] = body[NEST_DELEGATIONS_KEY].clone();
            }
            if writes && std::mem::take(&mut *l.lock().unwrap()) {
                return vec![Answer::Silence];
            }
            match r.params["path"].as_str() {
                Some("/rpc/preferences") => answer(r, 200, json!({"preferences": {"language": st["language"], "show_hidden_entries": st["show_hidden_entries"]}})),
                Some("/rpc/preferences/merge") => answer(r, 200, json!({"merge_commit_template": st["template"].as_str().unwrap_or(merge_template::DEFAULT)})),
                Some("/rpc/preferences/editor") => answer(r, 200, json!({"editor": {"line_height": st["line_height"]}})),
                Some("/rpc/ui-state") => answer(r, 200, json!({"ui_state": {NEST_DELEGATIONS_KEY: st["nest"]}})),
                _ => default_answer(r),
            }
        });
        Desk {
            desk,
            stored,
            lose_next_answer: lose,
            refuse_next: refuse,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_save_whose_answer_was_lost_shows_what_the_desktop_has() {
        let desk = settings_desk();
        let client = client(&desk.desk).await;
        let model = SettingsModel::new(client.clone());
        model.load(SettingsPane::General).await;
        assert_eq!(model.state().preferences.unwrap().language, Language::En);

        *desk.lose_next_answer.lock().unwrap() = true;
        model.set_show_hidden_entries(true).await;
        let state = model.state();
        assert!(state.preferences.unwrap().show_hidden_entries);
        assert_eq!(state.preferences_error, None, "it landed, so no error");

        *desk.refuse_next.lock().unwrap() = true;
        model.set_language(Language::Ja).await;
        let state = model.state();
        assert_eq!(
            state.preferences.unwrap().language,
            Language::En,
            "a refusal restores"
        );
        assert_eq!(state.preferences_error.as_deref(), Some("disk full"));
        client.link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn the_template_saves_on_commit_and_the_default_is_stored_as_none() {
        let desk = settings_desk();
        let client = client(&desk.desk).await;
        let model = SettingsModel::new(client.clone());
        model.load(SettingsPane::Workspace).await;
        let state = model.state();
        assert_eq!(state.template_draft, "{{title}}");
        assert_eq!(state.nest_delegations, Some(true), "nothing is stored yet");

        model.edit_template("{{title}} done".into());
        let commit = tokio::spawn(model.commit_template());
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(model.state().template_save, SaveState::Saved);
        commit.await.unwrap();
        assert_eq!(model.state().template_save, SaveState::Idle);
        assert_eq!(desk.stored.lock().unwrap()["template"], "{{title}} done");

        model.reset_template().await;
        assert!(desk.stored.lock().unwrap()["template"].is_null());
        assert_eq!(model.state().template_draft, merge_template::DEFAULT);

        model.set_nest_delegations(false).await;
        assert_eq!(desk.stored.lock().unwrap()["nest"], false);
        let reopened = SettingsModel::new(client.clone());
        reopened.load(SettingsPane::Workspace).await;
        assert_eq!(reopened.state().nest_delegations, Some(false));
        model.set_line_height(2.0).await;
        assert_eq!(model.state().line_height, Some(2.0));
        client.link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn agents_load_the_cli_rows_default_and_question_tool() {
        let desk = FakeDesk::new();
        let questions = Arc::new(Mutex::new(
            json!({"question_tool_agents": ["CLAUDE_CODE"], "question_tool_disabled": []}),
        ));
        let q = questions.clone();
        desk.answer(move |r| match r.params["path"].as_str() {
            Some("/rpc/cli-status") => answer(r, 200, json!({"agents": [{"name": "claude", "found": true, "path": "/c", "source": null, "version": "1", "install_hint": ""}], "server_version": "0.1.65", "latest_release": null, "update_available": false})),
            Some("/rpc/executor/profile") if r.params["method"] == "GET" => answer(r, 200, json!({"profile": {"executor": "CLAUDE_CODE", "variant": null}})),
            Some("/rpc/executor/profile") => answer(r, 200, json!({})),
            Some("/rpc/executor/question-tool") if r.params["method"] == "PUT" => {
                if r.params["body"]["executor"] == "CODEX" {
                    return answer(r, 400, json!({"error": {"code": "question_tool_flag"}}));
                }
                let mut q = q.lock().unwrap();
                q["question_tool_disabled"] = if r.params["body"]["enabled"] == true { json!([]) } else { json!(["CLAUDE_CODE"]) };
                answer(r, 200, q.clone())
            }
            Some("/rpc/executor/question-tool") => answer(r, 200, q.lock().unwrap().clone()),
            _ => default_answer(r),
        });
        let client = client(&desk).await;
        let model = SettingsModel::new(client.clone());
        model.load(SettingsPane::Agents).await;
        let state = model.state();
        assert_eq!(state.default_agent, Some(BaseCodingAgent::ClaudeCode));
        assert_eq!(state.cli_status.unwrap().installed_agents().len(), 1);
        let tool = state.question_tool.unwrap();
        assert_eq!(tool.is_on(BaseCodingAgent::ClaudeCode), Some(true));
        assert_eq!(tool.is_on(BaseCodingAgent::Codex), None);

        model
            .set_question_tool(false, BaseCodingAgent::ClaudeCode)
            .await;
        assert_eq!(
            model
                .state()
                .question_tool
                .unwrap()
                .is_on(BaseCodingAgent::ClaudeCode),
            Some(false)
        );
        model.set_default_agent(BaseCodingAgent::Codex).await;
        let state = model.state();
        assert_eq!(state.default_agent, Some(BaseCodingAgent::Codex));
        assert!(!state.default_agent_busy);
        let put = desk
            .received("request")
            .into_iter()
            .find(|r| is(r, "PUT", "/rpc/executor/profile"))
            .unwrap();
        assert_eq!(put.params["body"], json!({"executor": "CODEX"}));
        client.link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn mcp_edits_are_checked_saved_and_reported() {
        let desk = FakeDesk::new();
        let saved = Arc::new(Mutex::new(
            json!({"github": {"command": "gh", "env": {"TOKEN": "__chro_hidden__"}}}),
        ));
        let s = saved.clone();
        desk.answer(move |r| {
            let config = |servers: Value| json!({"servers": servers, "servers_path": ["mcpServers"], "template": {"mcpServers": {}}, "is_toml_config": false});
            match (r.params["method"].as_str(), r.params["path"].as_str()) {
                (Some("GET"), Some("/rpc/mcp-config")) => {
                    assert_eq!(r.params["query"]["executor"], "CLAUDE_CODE");
                    answer(r, 200, json!({"config_path": "~/.claude.json", "exists": true, "mcp_config": config(s.lock().unwrap().clone()), "servers_count": 1, "parse_error": null, "raw_content": null}))
                }
                (Some("PUT"), Some("/rpc/mcp-config")) => {
                    *s.lock().unwrap() = r.params["body"]["servers"].clone();
                    answer(r, 200, json!({"config_path": "~/.claude.json", "mcp_config": config(s.lock().unwrap().clone()), "servers_count": 1}))
                }
                (_, Some("/rpc/executor/mcp-status")) => answer(r, 200, json!({"ok": true, "servers": [{"name": "github", "command": "gh", "connected": true}], "error": null, "message": null})),
                (_, Some("/rpc/executor/profile")) => answer(r, 200, json!({"profile": {"executor": "CLAUDE_CODE", "variant": null}})),
                _ => default_answer(r),
            }
        });
        let client = client(&desk).await;
        let model = SettingsModel::new(client.clone());
        model.load(SettingsPane::Mcp).await;
        let state = model.state();
        assert_eq!(state.mcp_target(), BaseCodingAgent::ClaudeCode);
        assert!(state
            .mcp_text
            .starts_with("{\n  \"mcpServers\": {\n    \"github\": {"));
        assert!(!state.mcp_dirty());

        model.edit_mcp("{".into());
        assert_eq!(
            model.state().mcp_validation.as_deref(),
            Some("The configuration JSON contains a syntax error.")
        );
        model.edit_mcp(r#"{"mcpServers": {"github": {"command": "gh", "env": {"TOKEN": "x__chro_hidden__"}}}}"#.into());
        assert!(model
            .state()
            .mcp_validation
            .unwrap()
            .starts_with("MCP server \"github\" holds a hidden value"));
        model.edit_mcp(r#"{"mcpServers": {"github": {"command": "gh2", "env": {"TOKEN": "__chro_hidden__"}}}}"#.into());
        assert_eq!(model.state().mcp_validation, None);
        let save = tokio::spawn(model.save_mcp());
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(model.state().mcp_save, SaveState::Saved);
        save.await.unwrap();
        assert_eq!(saved.lock().unwrap()["github"]["command"], "gh2");
        assert!(!model.state().mcp_dirty());

        model.check_mcp_status().await;
        let state = model.state();
        assert!(state.mcp_status.unwrap().servers[0].connected);
        assert!(state.mcp_checked_at.is_some());
        client.link().stop();
    }

    #[test]
    fn device_settings_read_earlier_releases_values() {
        let defaults = Arc::new(MemoryDefaults::default());
        let device = DeviceSettings::new(defaults.clone());
        assert_eq!(device.theme(), ThemeChoice::System);
        assert_eq!(device.editor_font_size(), 15);
        assert!(device.switch(DeviceSettings::NOTIFICATIONS_ENABLED));
        defaults.set_string(DeviceSettings::THEME, Some("dark"));
        defaults.set_string(DeviceSettings::EDITOR_FONT_SIZE, Some("18"));
        defaults.set_string(DeviceSettings::NOTIFY_ON_INPUT_NEEDED, Some("0"));
        assert_eq!(device.theme(), ThemeChoice::Dark);
        assert_eq!(device.editor_font_size(), 18);
        assert!(!device.switch(DeviceSettings::NOTIFY_ON_INPUT_NEEDED));
        assert_eq!(
            merge_template::stored_value(&format!(" {} ", merge_template::DEFAULT)),
            None
        );
        assert_eq!(merge_template::stored_value("x"), Some("x".into()));
        assert_eq!(editor_choices::line_height_label(2.0), "2.0");
        assert_eq!(SettingsPane::from_id("mcp"), Some(SettingsPane::Mcp));
        assert_eq!(SettingsPane::from_id("developer"), None);
    }
}
