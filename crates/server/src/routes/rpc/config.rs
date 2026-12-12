//! Preferences and executor configuration endpoints.

use server_contract::{
    AppearanceConfigEnvelope, EditorConfigEnvelope, MergeSettingsEnvelope,
    NotificationConfigEnvelope, PreferencesEnvelope, PreferencesPayload, UiStateEnvelope,
    UiStateWriteRevision, UpdateAppearanceConfigRequest, UpdateEditorConfigRequest,
    UpdateMergeSettingsRequest, UpdateNotificationConfigRequest, UpdatePreferencesRequest,
};

use server_contract::{PiCredentialMutationResult, PiProviderQuery, SetPiApiKeyRequest};

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, put},
    Json, Router,
};
use config::{
    settings::{normalize_accent, normalize_merge_template, FONT_SIZES, LINE_HEIGHTS, TAB_SIZES},
    AppTheme, AppearanceConfig, DEFAULT_MERGE_COMMIT_TEMPLATE,
};
use executors::{
    check_mcp_status, delete_pi_credential, get_install_status_all, list_antigravity_models,
    list_pi_credentials, list_pi_models, load_mcp_config, save_mcp_config, set_pi_api_key,
    supports_question_tool, validate_launch_args, AntigravityModelOption, ExecutorConfigs,
    ExecutorInstallStatusResult, LaunchArgsError, LoadedMcpConfig, McpConfigPayload,
    McpStatusResult, PiCredentialInfo, PiModelOption, SavedMcpConfig,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use server_contract::{
    AgentLaunchSettingsEnvelope, BaseCodingAgent, ExecutorProfileId, QuestionToolEnvelope,
    ReasoningEffort, UpdateAgentLaunchSettingsRequest, UpdateQuestionToolRequest,
};
use server_contract::{UiStateReadQuery, UiStateWriteQuery};

use crate::{mobile::mcp_redaction, operator::DeviceCaller, ApiError, AppState};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/preferences", get(get_preferences).put(update_preferences))
        .route(
            "/preferences/editor",
            get(get_editor_config).put(update_editor_config),
        )
        .route(
            "/preferences/appearance",
            get(get_appearance_config).put(update_appearance_config),
        )
        .route(
            "/preferences/notifications",
            get(get_notification_config).put(update_notification_config),
        )
        .route(
            "/preferences/merge",
            get(get_merge_settings).put(update_merge_settings),
        )
        .route("/ui-state", get(get_ui_state).put(update_ui_state))
        .route(
            "/mcp-config",
            get(get_mcp_config_handler).put(update_mcp_config_handler),
        )
        .route("/executor/install-status", get(get_install_status_handler))
        .route("/executor/mcp-status", get(check_mcp_status_handler))
        .route("/executor/models", get(get_agent_models))
        .route("/executor/pi/models", get(get_pi_models_handler))
        .route(
            "/executor/antigravity/models",
            get(get_antigravity_models_handler),
        )
        .route("/executor/pi/credentials", get(get_pi_credentials_handler))
        .route(
            "/executor/pi/api-key",
            put(set_pi_api_key_handler).delete(delete_pi_credential_handler),
        )
        .route(
            "/executor/profile",
            get(get_executor_profile).put(update_executor_profile),
        )
        .route(
            "/executor/launch-settings",
            get(get_agent_launch_settings).put(update_agent_launch_settings),
        )
        .route(
            "/executor/question-tool",
            get(get_question_tool).put(update_question_tool),
        )
}

async fn get_preferences(
    State(state): State<AppState>,
) -> Result<Json<PreferencesEnvelope>, ApiError> {
    let config = state.runtime().current_config().await;
    Ok(Json(PreferencesEnvelope {
        preferences: PreferencesPayload {
            language: super::wire::response(config.language)?,
            show_hidden_entries: config.show_hidden_entries,
        },
    }))
}

async fn update_preferences(
    State(state): State<AppState>,
    Json(payload): Json<UpdatePreferencesRequest>,
) -> Result<Json<PreferencesEnvelope>, ApiError> {
    let language = super::wire::request(payload.language)?;
    let updated = state
        .runtime()
        .update_config(|config| {
            config.language = language;
            if let Some(flag) = payload.show_hidden_entries {
                config.show_hidden_entries = flag;
            }
        })
        .await?;
    Ok(Json(PreferencesEnvelope {
        preferences: PreferencesPayload {
            language: super::wire::response(updated.language)?,
            show_hidden_entries: updated.show_hidden_entries,
        },
    }))
}

async fn get_editor_config(
    State(state): State<AppState>,
) -> Result<Json<EditorConfigEnvelope>, ApiError> {
    let config = state.runtime().current_config().await;
    Ok(Json(EditorConfigEnvelope {
        editor: super::wire::response(config.editor)?,
    }))
}

async fn update_editor_config(
    State(state): State<AppState>,
    Json(payload): Json<UpdateEditorConfigRequest>,
) -> Result<Json<EditorConfigEnvelope>, ApiError> {
    let updated = state
        .runtime()
        .update_config(|config| {
            if let Some(v) = payload.font_size {
                config.editor.font_size = v.clamp(*FONT_SIZES.start(), *FONT_SIZES.end());
            }
            if let Some(v) = payload.font_family {
                config.editor.font_family = v;
            }
            if let Some(v) = payload.line_height {
                config.editor.line_height = v.clamp(*LINE_HEIGHTS.start(), *LINE_HEIGHTS.end());
            }
            if let Some(v) = payload.show_line_numbers {
                config.editor.show_line_numbers = v;
            }
            if let Some(v) = payload.line_wrapping {
                config.editor.line_wrapping = v;
            }
            if let Some(v) = payload.tab_size {
                config.editor.tab_size = if TAB_SIZES.contains(&v) { v } else { 4 };
            }
            if let Some(v) = payload.indent_with_spaces {
                config.editor.indent_with_spaces = v;
            }
            if let Some(v) = payload.vim_mode {
                config.editor.vim_mode = v;
            }
        })
        .await?;
    Ok(Json(EditorConfigEnvelope {
        editor: super::wire::response(updated.editor)?,
    }))
}

fn appearance_envelope(
    mut appearance: AppearanceConfig,
) -> Result<AppearanceConfigEnvelope, ApiError> {
    // The phone contract always includes this nullable key. Keep the
    // shared-file representation unchanged until an explicit edit.
    appearance
        .retained
        .entry("accent".to_string())
        .or_insert(Value::Null);
    Ok(AppearanceConfigEnvelope {
        appearance: super::wire::response(appearance)?,
    })
}

async fn get_appearance_config(
    State(state): State<AppState>,
) -> Result<Json<AppearanceConfigEnvelope>, ApiError> {
    let config = state.runtime().current_config().await;
    Ok(Json(appearance_envelope(config.appearance)?))
}

async fn update_appearance_config(
    State(state): State<AppState>,
    Json(payload): Json<UpdateAppearanceConfigRequest>,
) -> Result<Json<AppearanceConfigEnvelope>, ApiError> {
    let theme: Option<AppTheme> = super::wire::request(payload.theme)?;
    let updated = state
        .runtime()
        .update_config(|config| {
            if let Some(v) = theme {
                config.appearance.theme = v;
            }
            if let Some(accent) = payload.accent {
                let accent = accent.and_then(|value| normalize_accent(&value));
                config
                    .appearance
                    .retained
                    .insert("accent".into(), json!(accent));
            }
        })
        .await?;
    Ok(Json(appearance_envelope(updated.appearance)?))
}

async fn get_notification_config(
    State(state): State<AppState>,
) -> Result<Json<NotificationConfigEnvelope>, ApiError> {
    let config = state.runtime().current_config().await;
    Ok(Json(NotificationConfigEnvelope {
        notifications: super::wire::response(config.notifications)?,
    }))
}

async fn update_notification_config(
    State(state): State<AppState>,
    Json(payload): Json<UpdateNotificationConfigRequest>,
) -> Result<Json<NotificationConfigEnvelope>, ApiError> {
    let updated = state
        .runtime()
        .update_config(|config| {
            if let Some(v) = payload.enabled {
                config.notifications.enabled = v;
            }
            if let Some(v) = payload.on_task_complete {
                config.notifications.on_task_complete = v;
            }
            if let Some(v) = payload.on_input_needed {
                config.notifications.on_input_needed = v;
            }
        })
        .await?;
    Ok(Json(NotificationConfigEnvelope {
        notifications: super::wire::response(updated.notifications)?,
    }))
}

async fn get_merge_settings(
    State(state): State<AppState>,
) -> Result<Json<MergeSettingsEnvelope>, ApiError> {
    let config = state.runtime().current_config().await;
    let template = config
        .merge_commit_template
        .unwrap_or_else(|| DEFAULT_MERGE_COMMIT_TEMPLATE.to_string());
    Ok(Json(MergeSettingsEnvelope {
        merge_commit_template: template,
    }))
}

async fn update_merge_settings(
    State(state): State<AppState>,
    Json(payload): Json<UpdateMergeSettingsRequest>,
) -> Result<Json<MergeSettingsEnvelope>, ApiError> {
    let updated = state
        .runtime()
        .update_config(|config| {
            config.merge_commit_template =
                normalize_merge_template(payload.merge_commit_template.as_deref());
        })
        .await?;
    let template = updated
        .merge_commit_template
        .unwrap_or_else(|| DEFAULT_MERGE_COMMIT_TEMPLATE.to_string());
    Ok(Json(MergeSettingsEnvelope {
        merge_commit_template: template,
    }))
}

#[derive(Debug, Serialize)]
struct ExecutorProfileEnvelope {
    profile: ExecutorProfileId,
    profiles: ExecutorConfigs,
}

/// Deserialize an optional field that distinguishes "key absent" (leave the
/// value unchanged) from "key present and null" (clear it). Without this,
/// serde maps both to `None` and an executor-only update would silently reset
/// the variant.
fn double_option<'de, D, T>(de: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Some(Option::deserialize(de)?))
}

#[derive(Debug, Default, Deserialize)]
struct UpdateExecutorProfileRequest {
    /// The executor to use (e.g., "CLAUDE_CODE", "CODEX", "ANTIGRAVITY")
    #[serde(default)]
    executor: Option<BaseCodingAgent>,
    /// The variant to use (e.g., "DEFAULT"). Absent leaves
    /// the variant untouched; explicit `null` resets it to the default variant.
    #[serde(default, deserialize_with = "double_option")]
    variant: Option<Option<String>>,
    /// The default model for new sessions. Absent leaves it untouched;
    /// `null` or blank falls back to the agent's own default.
    #[serde(default, deserialize_with = "double_option")]
    model: Option<Option<String>>,
    /// The default reasoning level for new sessions, with the same absent /
    /// `null` semantics as `model`.
    #[serde(default, deserialize_with = "double_option")]
    reasoning_effort: Option<Option<ReasoningEffort>>,
}

impl UpdateExecutorProfileRequest {
    /// Apply the update. A variant, model, reasoning level and speed belong to
    /// one agent, so switching to another agent drops them before the
    /// request's own values are applied.
    fn apply(self, profile: &mut ExecutorProfileId) {
        if let Some(executor) = self.executor {
            if executor != profile.executor {
                profile.variant = None;
                profile.model = None;
                profile.reasoning_effort = None;
                profile.speed = None;
            }
            profile.executor = executor;
        }
        if let Some(variant) = self.variant {
            profile.variant = variant;
        }
        if let Some(model) = self.model {
            profile.model = model.and_then(|value| {
                let trimmed = value.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            });
        }
        if let Some(reasoning_effort) = self.reasoning_effort {
            profile.reasoning_effort = reasoning_effort;
        }
    }
}

async fn get_executor_profile(
    State(state): State<AppState>,
) -> Result<Json<ExecutorProfileEnvelope>, ApiError> {
    let config = state.runtime().current_config().await;
    Ok(Json(ExecutorProfileEnvelope {
        profile: config.executor_profile,
        profiles: ExecutorConfigs::get_cached(),
    }))
}

async fn update_executor_profile(
    State(state): State<AppState>,
    Json(payload): Json<UpdateExecutorProfileRequest>,
) -> Result<Json<ExecutorProfileEnvelope>, ApiError> {
    let updated = state
        .runtime()
        .update_config(|config| payload.apply(&mut config.executor_profile))
        .await?;

    state
        .runtime()
        .events()
        .emit_ui_event(log_types::UiEventKind::SettingsChanged, None);

    Ok(Json(ExecutorProfileEnvelope {
        profile: updated.executor_profile,
        profiles: ExecutorConfigs::get_cached(),
    }))
}

fn question_tool_envelope(config: &config::Config) -> QuestionToolEnvelope {
    QuestionToolEnvelope {
        question_tool_agents: BaseCodingAgent::ALL
            .into_iter()
            .filter(|agent| supports_question_tool(*agent))
            .map(|agent| agent.to_string())
            .collect(),
        question_tool_disabled: config
            .question_tool_disabled
            .iter()
            .map(ToString::to_string)
            .collect(),
    }
}

fn launch_settings_envelope(config: config::Config) -> AgentLaunchSettingsEnvelope {
    AgentLaunchSettingsEnvelope {
        question_tool: question_tool_envelope(&config),
        launch_args: config
            .agent_launch_args
            .into_iter()
            .map(|(agent, args)| (agent.to_string(), args))
            .collect(),
    }
}

/// Why an update was refused. Rejections answer
/// `{error: {code, message, flag?}}` so the client can word them itself.
enum LaunchSettingsError {
    Rejected(LaunchArgsError),
    QuestionToolUnsupported,
    Api(ApiError),
}

impl From<local_runtime::RuntimeError> for LaunchSettingsError {
    fn from(err: local_runtime::RuntimeError) -> Self {
        Self::Api(err.into())
    }
}

impl IntoResponse for LaunchSettingsError {
    fn into_response(self) -> Response {
        let body = match self {
            Self::Api(err) => return err.into_response(),
            Self::QuestionToolUnsupported => json!({ "error": {
                "code": "question_tool_unsupported",
                "message": "this agent has no question tool to turn off",
            }}),
            Self::Rejected(err) => {
                let message = err.to_string();
                match err {
                    LaunchArgsError::Unparseable => {
                        json!({ "error": { "code": "unparseable", "message": message } })
                    }
                    LaunchArgsError::ReservedFlag { flag } => json!({
                        "error": { "code": "reserved_flag", "message": message, "flag": flag }
                    }),
                    LaunchArgsError::QuestionToolFlag => {
                        json!({ "error": { "code": "question_tool_flag", "message": message } })
                    }
                }
            }
        };
        (StatusCode::BAD_REQUEST, Json(body)).into_response()
    }
}

async fn get_agent_launch_settings(
    State(state): State<AppState>,
) -> Result<Json<AgentLaunchSettingsEnvelope>, ApiError> {
    Ok(Json(launch_settings_envelope(
        state.runtime().current_config().await,
    )))
}

async fn update_agent_launch_settings(
    State(state): State<AppState>,
    Json(payload): Json<UpdateAgentLaunchSettingsRequest>,
) -> Result<Json<AgentLaunchSettingsEnvelope>, LaunchSettingsError> {
    let updated = apply_launch_settings(&state, payload).await?;
    Ok(Json(launch_settings_envelope(updated)))
}

async fn get_question_tool(
    State(state): State<AppState>,
) -> Result<Json<QuestionToolEnvelope>, ApiError> {
    Ok(Json(question_tool_envelope(
        &state.runtime().current_config().await,
    )))
}

async fn update_question_tool(
    State(state): State<AppState>,
    Json(payload): Json<UpdateQuestionToolRequest>,
) -> Result<Json<QuestionToolEnvelope>, LaunchSettingsError> {
    let update = UpdateAgentLaunchSettingsRequest {
        executor: payload.executor,
        args: None,
        question_tool: Some(payload.enabled),
    };
    let updated = apply_launch_settings(&state, update).await?;
    Ok(Json(question_tool_envelope(&updated)))
}

async fn apply_launch_settings(
    state: &AppState,
    payload: UpdateAgentLaunchSettingsRequest,
) -> Result<config::Config, LaunchSettingsError> {
    let executor = payload.executor;
    let args = payload
        .args
        .map(|raw| validate_launch_args(executor, &raw))
        .transpose()
        .map_err(LaunchSettingsError::Rejected)?;
    if payload.question_tool.is_some() && !supports_question_tool(executor) {
        return Err(LaunchSettingsError::QuestionToolUnsupported);
    }
    let updated = state
        .runtime()
        .update_config(|config| {
            match args {
                Some(args) if args.is_empty() => {
                    config.agent_launch_args.remove(&executor);
                }
                Some(args) => {
                    config.agent_launch_args.insert(executor, args);
                }
                None => {}
            }
            match payload.question_tool {
                Some(true) => {
                    config.question_tool_disabled.remove(&executor);
                }
                Some(false) => {
                    config.question_tool_disabled.insert(executor);
                }
                None => {}
            }
        })
        .await?;
    Ok(updated)
}

#[derive(Debug, Deserialize)]
struct McpConfigQuery {
    #[serde(default)]
    executor: Option<BaseCodingAgent>,
}

#[derive(Debug, Serialize)]
struct McpConfigResponse {
    config_path: String,
    exists: bool,
    mcp_config: McpConfigPayload,
    servers_count: usize,
    parse_error: Option<String>,
    raw_content: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SaveMcpConfigRequest {
    servers: Value,
    #[serde(default)]
    executor: Option<BaseCodingAgent>,
}

#[derive(Debug, Serialize)]
struct McpConfigSaveResponse {
    config_path: String,
    mcp_config: McpConfigPayload,
    servers_count: usize,
}

async fn get_mcp_config_handler(
    device: DeviceCaller,
    Query(query): Query<McpConfigQuery>,
) -> Result<Json<McpConfigResponse>, ApiError> {
    let executor = query.executor.unwrap_or(BaseCodingAgent::ClaudeCode);
    let LoadedMcpConfig {
        config_path,
        exists,
        mut mcp_config,
        servers_count,
        parse_error,
        raw_content,
    } = load_mcp_config(executor, None).await?;

    if device.is_some() {
        // The file's raw text and the parser's message (which can quote a
        // line of it) stay on the computer.
        mcp_config.servers = mcp_redaction::redact_servers(&mcp_config.servers);
        return Ok(Json(McpConfigResponse {
            config_path: config_path.to_string_lossy().into_owned(),
            exists,
            mcp_config,
            servers_count,
            parse_error: parse_error.map(|_| UNPARSEABLE_FOR_DEVICE.to_string()),
            raw_content: None,
        }));
    }
    Ok(Json(McpConfigResponse {
        config_path: config_path.to_string_lossy().into_owned(),
        exists,
        mcp_config,
        servers_count,
        parse_error,
        raw_content,
    }))
}

const UNPARSEABLE_FOR_DEVICE: &str =
    "The MCP configuration file on the computer could not be parsed. Fix it on the computer.";

async fn update_mcp_config_handler(
    device: DeviceCaller,
    Query(query): Query<McpConfigQuery>,
    Json(payload): Json<SaveMcpConfigRequest>,
) -> Result<Json<McpConfigSaveResponse>, ApiError> {
    let executor = payload
        .executor
        .or(query.executor)
        .unwrap_or(BaseCodingAgent::ClaudeCode);
    let servers = if device.is_some() {
        // A device edits the redacted view: put the hidden values back. A
        // file that does not parse would be replaced wholesale by a save, so
        // a device may not save over it.
        let current = load_mcp_config(executor, None).await?;
        if current.parse_error.is_some() {
            return Err(ApiError::BadRequest(UNPARSEABLE_FOR_DEVICE.to_string()));
        }
        mcp_redaction::restore_servers(payload.servers, &current.mcp_config.servers)
            .map_err(|err| ApiError::BadRequest(err.to_string()))?
    } else {
        payload.servers
    };
    let SavedMcpConfig {
        config_path,
        mut mcp_config,
        servers_count,
    } = save_mcp_config(executor, servers, None).await?;

    if device.is_some() {
        mcp_config.servers = mcp_redaction::redact_servers(&mcp_config.servers);
    }
    Ok(Json(McpConfigSaveResponse {
        config_path: config_path.to_string_lossy().into_owned(),
        mcp_config,
        servers_count,
    }))
}

#[derive(Debug, Deserialize)]
struct CheckMcpStatusQuery {
    executor: Option<BaseCodingAgent>,
}

async fn check_mcp_status_handler(
    device: DeviceCaller,
    Query(query): Query<CheckMcpStatusQuery>,
) -> Json<McpStatusResult> {
    let executor = query.executor.unwrap_or(BaseCodingAgent::ClaudeCode);
    let mut status = check_mcp_status(executor).await;
    if device.is_some() {
        // The CLI reports each server's command line, URLs included.
        for server in &mut status.servers {
            server.command = mcp_redaction::redact_text(&server.command);
        }
        status.error = status.error.as_deref().map(mcp_redaction::redact_text);
        status.message = status.message.as_deref().map(mcp_redaction::redact_text);
    }
    Json(status)
}

/// Configured pi models for the runtime picker. Empty when pi is unconfigured or
/// unreachable, in which case the picker falls back to "Default".
async fn get_pi_models_handler() -> Json<Vec<PiModelOption>> {
    Json(list_pi_models().await.unwrap_or_default())
}

/// Models the signed-in Antigravity account offers, for the runtime picker.
/// Empty when the CLI is missing, signed out or unreachable.
async fn get_antigravity_models_handler() -> Json<Vec<AntigravityModelOption>> {
    Json(list_antigravity_models().await)
}

/// Providers configured in pi's auth file (no secrets returned).
async fn get_pi_credentials_handler() -> Json<Vec<PiCredentialInfo>> {
    Json(list_pi_credentials())
}

/// Store an API key for a pi provider in `~/.pi/agent/auth.json`.
async fn set_pi_api_key_handler(
    Json(payload): Json<SetPiApiKeyRequest>,
) -> Json<PiCredentialMutationResult> {
    match set_pi_api_key(&payload.provider, &payload.key) {
        Ok(()) => Json(PiCredentialMutationResult {
            ok: true,
            message: None,
        }),
        Err(err) => Json(PiCredentialMutationResult {
            ok: false,
            message: Some(err.to_string()),
        }),
    }
}

/// Remove a pi provider credential.
async fn delete_pi_credential_handler(
    Query(query): Query<PiProviderQuery>,
) -> Json<PiCredentialMutationResult> {
    match delete_pi_credential(&query.provider) {
        Ok(()) => Json(PiCredentialMutationResult {
            ok: true,
            message: None,
        }),
        Err(err) => Json(PiCredentialMutationResult {
            ok: false,
            message: Some(err.to_string()),
        }),
    }
}

async fn get_install_status_handler() -> Json<ExecutorInstallStatusResult> {
    Json(get_install_status_all().await)
}

// -- UI State (replaces localStorage) --

fn ui_state_revision(ui_state: &serde_json::Map<String, Value>) -> String {
    use sha2::{Digest, Sha256};
    let bytes = serde_json::to_vec(ui_state).expect("a JSON map serializes");
    format!("sha256:{:x}", Sha256::digest(bytes))
}

async fn get_ui_state(
    State(state): State<AppState>,
    Query(query): Query<UiStateReadQuery>,
) -> Result<Response, ApiError> {
    let known_revision = query.known_revision;
    let current = state
        .runtime()
        .read_config(|config| {
            let revision = ui_state_revision(&config.ui_state);
            (known_revision.as_ref() != Some(&revision))
                .then(|| (config.ui_state.clone(), revision))
        })
        .await;
    let Some((ui_state, revision)) = current else {
        return Ok(StatusCode::NOT_MODIFIED.into_response());
    };
    Ok(Json(UiStateEnvelope {
        ui_state,
        database: state.runtime().db().database_id().await?,
        revision,
    })
    .into_response())
}

async fn update_ui_state(
    State(state): State<AppState>,
    Query(query): Query<UiStateWriteQuery>,
    Json(payload): Json<serde_json::Map<String, Value>>,
) -> Result<Response, ApiError> {
    let mut previous_revision = String::new();
    let updated = state
        .runtime()
        .update_config(|config| {
            previous_revision = ui_state_revision(&config.ui_state);
            for (key, value) in payload {
                if value.is_null() {
                    config.ui_state.remove(&key);
                } else {
                    config.ui_state.insert(key, value);
                }
            }
        })
        .await?;
    let database = state.runtime().db().database_id().await?;
    let revision = ui_state_revision(&updated.ui_state);
    if query.response.as_deref() == Some("revision") {
        return Ok(Json(UiStateWriteRevision {
            database,
            previous_revision,
            revision,
        })
        .into_response());
    }
    Ok(Json(UiStateEnvelope {
        ui_state: updated.ui_state,
        database,
        revision,
    })
    .into_response())
}

#[derive(Default, Deserialize)]
struct ModelCatalogQuery {
    #[serde(default)]
    refresh: bool,
}

async fn get_agent_models(
    State(state): State<AppState>,
    Query(query): Query<ModelCatalogQuery>,
) -> Json<Vec<server_contract::model_catalog::AgentModelOption>> {
    Json(served_catalogs(&state, query.refresh).await)
}

/// The Codex and Grok catalogs, cached on disk; `refresh` asks the CLIs again
/// unless another refresh is already running.
pub(crate) async fn served_catalogs(
    state: &AppState,
    refresh: bool,
) -> Vec<server_contract::model_catalog::AgentModelOption> {
    use server_contract::BaseCodingAgent;
    let dir = state
        .identity
        .file
        .parent()
        .expect("runtime data directory");
    let lock = state.model_catalog_refresh.try_lock();
    let (mut codex, grok) = if refresh && lock.is_ok() {
        tokio::join!(
            super::model_catalog::refresh(dir, BaseCodingAgent::Codex),
            super::model_catalog::refresh(dir, BaseCodingAgent::Grok)
        )
    } else {
        (
            super::model_catalog::load(dir, BaseCodingAgent::Codex),
            super::model_catalog::load(dir, BaseCodingAgent::Grok),
        )
    };
    codex.extend(grok);
    codex
}

#[cfg(test)]
mod ui_state_tests {
    use super::*;

    use axum::body::to_bytes;

    async fn read(state: &AppState, known_revision: Option<&str>) -> (StatusCode, Value) {
        let query = UiStateReadQuery {
            known_revision: known_revision.map(str::to_string),
        };
        body(
            get_ui_state(State(state.clone()), Query(query))
                .await
                .unwrap(),
        )
        .await
    }

    async fn write(state: &AppState, key: &str, response: Option<&str>) -> (StatusCode, Value) {
        let payload = [(key.to_string(), json!(1))].into_iter().collect();
        let query = UiStateWriteQuery {
            response: response.map(str::to_string),
        };
        body(
            update_ui_state(State(state.clone()), Query(query), Json(payload))
                .await
                .unwrap(),
        )
        .await
    }

    async fn body(response: Response) -> (StatusCode, Value) {
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, value)
    }

    #[tokio::test]
    async fn names_the_database_the_same_on_every_read_and_write() {
        let app = crate::test_support::app().await;
        let (_, read) = read(&app.state, None).await;
        let (_, written) = write(&app.state, "chro.check", None).await;
        assert!(!read["database"].as_str().unwrap().is_empty());
        assert_eq!(written["database"], read["database"]);
        assert_eq!(
            read["database"],
            app.state.runtime().db().database_id().await.unwrap()
        );
    }

    #[tokio::test]
    async fn every_read_and_write_reports_the_revision_of_the_state_it_holds() {
        let app = crate::test_support::app().await;
        let (_, before) = read(&app.state, None).await;
        let (_, written) = write(&app.state, "chro.check", None).await;
        let (_, after) = read(&app.state, None).await;

        assert!(before["revision"].as_str().unwrap().starts_with("sha256:"));
        assert_ne!(written["revision"], before["revision"]);
        assert_eq!(after["revision"], written["revision"]);
        assert_eq!(after["ui_state"]["chro.check"], json!(1));
    }

    #[tokio::test]
    async fn a_read_that_knows_the_current_revision_is_not_modified_and_has_no_body() {
        let app = crate::test_support::app().await;
        let (_, current) = read(&app.state, None).await;
        let revision = current["revision"].as_str().unwrap();

        assert_eq!(
            read(&app.state, Some(revision)).await,
            (StatusCode::NOT_MODIFIED, Value::Null)
        );
        let (status, stale) = read(&app.state, Some("sha256:stale")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(stale, current);
    }

    #[tokio::test]
    async fn a_write_asking_for_the_revision_names_the_one_it_replaced_and_omits_the_state() {
        let app = crate::test_support::app().await;
        let (_, before) = read(&app.state, None).await;
        let (status, written) = write(&app.state, "chro.check", Some("revision")).await;
        let (_, after) = read(&app.state, None).await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            written,
            json!({
                "database": before["database"],
                "previous_revision": before["revision"],
                "revision": after["revision"],
            })
        );
    }
}

#[cfg(test)]
mod launch_settings_tests {
    use super::*;
    use axum::body::to_bytes;

    type Rejection = (StatusCode, Value);

    async fn put(
        state: &AppState,
        executor: BaseCodingAgent,
        args: Option<&str>,
        question_tool: Option<bool>,
    ) -> Result<AgentLaunchSettingsEnvelope, Rejection> {
        let request = UpdateAgentLaunchSettingsRequest {
            executor,
            args: args.map(str::to_string),
            question_tool,
        };
        match update_agent_launch_settings(State(state.clone()), Json(request)).await {
            Ok(Json(envelope)) => Ok(envelope),
            Err(err) => {
                let response = err.into_response();
                let status = response.status();
                let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
                Err((status, serde_json::from_slice(&bytes).unwrap()))
            }
        }
    }

    async fn read(state: &AppState) -> AgentLaunchSettingsEnvelope {
        let Json(envelope) = get_agent_launch_settings(State(state.clone()))
            .await
            .unwrap();
        envelope
    }

    #[tokio::test]
    async fn stores_trims_and_clears_launch_args_per_agent() {
        let app = crate::test_support::app().await;
        let saved = put(
            &app.state,
            BaseCodingAgent::ClaudeCode,
            Some("  --append-system-prompt \"Ask first.\"  "),
            None,
        )
        .await
        .expect("accepted");
        assert_eq!(
            saved
                .launch_args
                .get(&BaseCodingAgent::ClaudeCode.to_string())
                .map(String::as_str),
            Some("--append-system-prompt \"Ask first.\"")
        );
        assert_eq!(read(&app.state).await.launch_args, saved.launch_args);

        let cleared = put(&app.state, BaseCodingAgent::ClaudeCode, Some("   "), None)
            .await
            .expect("accepted");
        assert!(!cleared
            .launch_args
            .contains_key(&BaseCodingAgent::ClaudeCode.to_string()));
    }

    #[tokio::test]
    async fn refuses_reserved_flags_with_a_coded_error_and_keeps_the_old_value() {
        let app = crate::test_support::app().await;
        put(
            &app.state,
            BaseCodingAgent::Pi,
            Some("--verbose-tools"),
            None,
        )
        .await
        .expect("accepted");

        let (status, body) = put(&app.state, BaseCodingAgent::Pi, Some("--model x"), None)
            .await
            .expect_err("refused");
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"]["code"], "reserved_flag");
        assert_eq!(body["error"]["flag"], "--model");
        assert_eq!(
            read(&app.state)
                .await
                .launch_args
                .get(&BaseCodingAgent::Pi.to_string())
                .map(String::as_str),
            Some("--verbose-tools")
        );
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn refuses_unparseable_arguments() {
        let app = crate::test_support::app().await;
        let (status, body) = put(&app.state, BaseCodingAgent::Codex, Some("-c \"open"), None)
            .await
            .expect_err("refused");
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"]["code"], "unparseable");
    }

    #[tokio::test]
    async fn toggles_the_question_tool_for_agents_that_have_one() {
        let app = crate::test_support::app().await;
        let initial = read(&app.state).await;
        assert_eq!(
            initial.question_tool.question_tool_agents,
            vec![BaseCodingAgent::ClaudeCode.to_string()]
        );
        assert!(
            initial.question_tool.question_tool_disabled.is_empty(),
            "on by default"
        );

        let off = put(&app.state, BaseCodingAgent::ClaudeCode, None, Some(false))
            .await
            .expect("accepted");
        assert!(off
            .question_tool
            .question_tool_disabled
            .contains(&BaseCodingAgent::ClaudeCode.to_string()));

        let on = put(&app.state, BaseCodingAgent::ClaudeCode, None, Some(true))
            .await
            .expect("accepted");
        assert!(on.question_tool.question_tool_disabled.is_empty());

        let (status, body) = put(&app.state, BaseCodingAgent::Codex, None, Some(false))
            .await
            .expect_err("refused");
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"]["code"], "question_tool_unsupported");
    }

    #[tokio::test]
    async fn sends_question_tool_flags_to_the_setting() {
        let app = crate::test_support::app().await;
        let (_, body) = put(
            &app.state,
            BaseCodingAgent::ClaudeCode,
            Some("--disallowedTools AskUserQuestion"),
            None,
        )
        .await
        .expect_err("refused");
        assert_eq!(body["error"]["code"], "question_tool_flag");
    }
}

#[cfg(test)]
mod executor_profile_tests {
    use super::*;

    async fn put(state: &AppState, body: Value) -> ExecutorProfileId {
        let request = serde_json::from_value(body).unwrap();
        let Json(envelope) = update_executor_profile(State(state.clone()), Json(request))
            .await
            .unwrap();
        envelope.profile
    }

    #[tokio::test]
    async fn default_model_and_reasoning_are_saved_with_the_agent() {
        let app = crate::test_support::app().await;
        put(&app.state, json!({"executor": "CODEX", "variant": null})).await;
        let profile = put(
            &app.state,
            json!({"model": "gpt-5.5", "reasoning_effort": "xhigh"}),
        )
        .await;
        assert_eq!(profile.executor, BaseCodingAgent::Codex);
        assert_eq!(profile.model.as_deref(), Some("gpt-5.5"));
        assert_eq!(profile.reasoning_effort, Some(ReasoningEffort::Xhigh));

        let reread = app.state.runtime().current_config().await.executor_profile;
        assert_eq!(reread, profile);
    }

    #[tokio::test]
    async fn an_absent_field_keeps_its_value_and_null_clears_it() {
        let app = crate::test_support::app().await;
        put(
            &app.state,
            json!({"executor": "CODEX", "model": "gpt-5.5", "reasoning_effort": "high"}),
        )
        .await;
        let profile = put(&app.state, json!({"reasoning_effort": null})).await;
        assert_eq!(profile.model.as_deref(), Some("gpt-5.5"));
        assert_eq!(profile.reasoning_effort, None);
    }

    /// A model and reasoning level belong to one agent: switching the default
    /// agent must not carry a Codex model over to Antigravity.
    #[tokio::test]
    async fn switching_the_agent_drops_the_previous_agents_model_and_reasoning() {
        let app = crate::test_support::app().await;
        put(
            &app.state,
            json!({"executor": "CODEX", "model": "gpt-5.5", "reasoning_effort": "high"}),
        )
        .await;
        let profile = put(&app.state, json!({"executor": "ANTIGRAVITY"})).await;
        assert_eq!(profile.executor, BaseCodingAgent::Antigravity);
        assert_eq!(profile.model, None);
        assert_eq!(profile.reasoning_effort, None);
        assert_eq!(profile.speed, None);
    }

    #[tokio::test]
    async fn reselecting_the_same_agent_keeps_its_model() {
        let app = crate::test_support::app().await;
        put(
            &app.state,
            json!({"executor": "CODEX", "model": "gpt-5.5", "reasoning_effort": "high"}),
        )
        .await;
        let profile = put(&app.state, json!({"executor": "CODEX"})).await;
        assert_eq!(profile.model.as_deref(), Some("gpt-5.5"));
        assert_eq!(profile.reasoning_effort, Some(ReasoningEffort::High));
    }

    #[tokio::test]
    async fn trims_model_ids_and_persists_antigravity_models() {
        let app = crate::test_support::app().await;

        let codex = put(
            &app.state,
            json!({
                "executor": "CODEX",
                "variant": "PLAN",
                "model": " gpt-5.6-terra ",
                "reasoning_effort": "xhigh"
            }),
        )
        .await;
        assert_eq!(codex.executor, BaseCodingAgent::Codex);
        assert_eq!(codex.variant.as_deref(), Some("PLAN"));
        assert_eq!(codex.model.as_deref(), Some("gpt-5.6-terra"));
        assert_eq!(codex.reasoning_effort, Some(ReasoningEffort::Xhigh));

        let agy = put(
            &app.state,
            json!({
                "executor": "ANTIGRAVITY",
                "model": "gemini-4-carbon-high"
            }),
        )
        .await;
        assert_eq!(agy.executor, BaseCodingAgent::Antigravity);
        assert_eq!(agy.variant, None);
        assert_eq!(agy.model.as_deref(), Some("gemini-4-carbon-high"));
        assert_eq!(agy.reasoning_effort, None);

        let cleared = put(&app.state, json!({"model": "   "})).await;
        assert_eq!(cleared.model, None);
    }
}
