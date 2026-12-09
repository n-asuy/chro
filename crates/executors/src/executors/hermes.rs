//! Hermes Agent executor.
//!
//! Hermes runs as `hermes acp`, its Agent Client Protocol server: chro is the
//! ACP client. Each run starts one `hermes acp` process, opens (or resumes, or
//! forks) a session in it, sends one prompt, and ends when the prompt's
//! response arrives.
//!
//! From Hermes 0.23 the ACP server is a projection of a per-profile gateway
//! process that runs every session's turns and tools and outlives the client
//! that started it. Two consequences shape this executor:
//!
//! - chro's session identity is stripped from the launch environment. The
//!   first client starts the gateway with its own environment, so an inherited
//!   identity would make every later Hermes session's tools act as this chro
//!   session, and chro's session sweeper would stop the shared gateway when
//!   this session ends.
//! - Stopping a run cancels the turn over the protocol (`session/cancel`) and
//!   waits for Hermes to settle it before the process is terminated: killing
//!   the client alone leaves the turn running in the gateway.

pub mod tools;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use derivative::Derivative;
use events::MsgStore;
use log_types::LogEntry;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use crate::{
    approvals::ExecutorApprovalService,
    cli_manifest,
    command::{CmdOverrides, CommandBuildError, CommandBuilder, apply_overrides},
    env::ExecutionEnv,
    executors::{
        AppendPrompt, AvailabilityInfo, ExecutorError, SpawnedChild, StandardCodingAgentExecutor,
        acp::{
            self, AcpError, AcpProfile, Approvals, SessionSetting, SessionTarget, Turn,
            client::AcpClient, protocol::PermissionRequest, protocol::RpcError,
        },
    },
    spawn::Invocation,
};

/// Hermes' edit mode when tools run unattended: file edits are allowed
/// without asking (sensitive paths still ask, and chro allows those).
const UNATTENDED_MODE: &str = "dont_ask";
/// Hermes' edit mode when chro gates tools: ask before every edit.
const GATED_MODE: &str = "default";

/// The notice Hermes replies with when it has no model provider, before it
/// fails the turn with a generic error. Its own words, never the model's.
const NO_PROVIDER_NOTICE: &str = "Hermes is not connected to any AI provider yet.";

/// How chro reads Hermes' side of ACP.
pub static PROFILE: AcpProfile = AcpProfile {
    name: "Hermes",
    session_id_key: "chro_hermes_session_id",
    error_key: "chro_hermes_error",
    launch_hint: "Check that `hermes acp --check` passes.",
    update_hint: "Update it with `hermes update`.",
    asks_person,
    render_tool: tools::render,
    stderr_error: |_| None,
    classify_error,
};

/// Whether only a person may answer: a question the model asked
/// (`clarify-*`, one option per choice plus Skip) or the confirmation of a
/// guarded model switch (`model-confirm-*`). Anything else is a tool Hermes'
/// approval rules flagged.
fn asks_person(request: &PermissionRequest) -> bool {
    let id = request.tool_call.tool_call_id.as_str();
    id.starts_with("clarify-") || id.starts_with("model-confirm-")
}

fn classify_error(client: &AcpClient, _error: &RpcError) -> Option<AcpError> {
    // Hermes says it has no provider, then fails the turn generically.
    is_no_provider_notice(&client.reply_head()).then(|| {
        AcpError::setup_required(
            "Hermes has no model provider. Run `hermes model` in a terminal to choose one.",
        )
    })
}

fn is_no_provider_notice(text: &str) -> bool {
    text.trim_start_matches(['\u{26A0}', '\u{FE0F}', ' '])
        .starts_with(NO_PROVIDER_NOTICE)
}

/// The marker line for an error chro raised around a Hermes run.
pub fn error_line(message: &str) -> String {
    AcpError::other(message).line(&PROFILE)
}

/// Returns the Hermes home directory (`HERMES_HOME`, else `~/.hermes`).
pub fn hermes_home() -> Option<PathBuf> {
    cli_manifest::resolve_home(&cli_manifest::HERMES)
}

/// Hermes Agent configuration.
///
/// The model, provider and command approval rules are Hermes' own profile
/// settings (`hermes model`, `config.yaml`), not chro's.
#[derive(Derivative, Clone, Serialize, Deserialize, TS, JsonSchema, Default)]
#[derivative(Debug, PartialEq)]
pub struct Hermes {
    /// Extra text appended to the prompt.
    #[serde(default)]
    pub append_prompt: AppendPrompt,
    /// Route edits and flagged commands through chro's approval flow instead
    /// of allowing them. Defaults to unattended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approvals: Option<bool>,
    /// Command overrides.
    #[serde(flatten)]
    pub cmd: CmdOverrides,

    #[serde(skip)]
    #[ts(skip)]
    #[schemars(skip)]
    #[derivative(Debug = "ignore", PartialEq = "ignore")]
    approvals_service: Option<Arc<dyn ExecutorApprovalService>>,
}

/// chro starts `hermes acp` with no flags of its own.
pub(crate) const RESERVED_LAUNCH_FLAGS: &[&str] = &[];

impl Hermes {
    fn auto_approve(&self) -> bool {
        !self.approvals.unwrap_or(false)
    }

    fn mode(&self) -> &'static str {
        if self.auto_approve() {
            UNATTENDED_MODE
        } else {
            GATED_MODE
        }
    }

    fn build_command_builder(&self) -> Result<CommandBuilder, CommandBuildError> {
        let builder = CommandBuilder::for_manifest(&cli_manifest::HERMES).extend_params(["acp"]);
        apply_overrides(builder, &self.cmd)
    }

    async fn spawn_internal(
        &self,
        current_dir: &Path,
        prompt: &str,
        env: &ExecutionEnv,
        target: SessionTarget,
    ) -> Result<SpawnedChild, ExecutorError> {
        let env = env.clone().with_profile(&self.cmd);
        let Invocation { program, args } = self
            .build_command_builder()?
            .build_initial()?
            .into_resolved()
            .await?;

        let mut process = process::tokio_command(&program);
        process
            .kill_on_drop(true)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .current_dir(current_dir)
            .args(&args)
            .env("NO_COLOR", "1")
            // Hermes prints some failures with `print()`; buffered, they would
            // reach the pipe only at exit, after the turn was already settled.
            .env("PYTHONUNBUFFERED", "1");
        env.apply_to_shared_process_command(&mut process);

        let mode = self.mode();
        acp::start(
            &PROFILE,
            process::group(&mut process).spawn()?,
            Approvals {
                service: self.approvals_service.clone(),
                auto_approve: self.auto_approve(),
            },
            Turn {
                cwd: current_dir.to_path_buf(),
                prompt: self.append_prompt.combine_prompt(prompt),
                target,
                configure: Box::new(move |_| {
                    Ok(vec![SessionSetting::optional(
                        "session/set_mode",
                        json!({ "modeId": mode }),
                    )])
                }),
            },
        )
    }
}

#[async_trait]
impl StandardCodingAgentExecutor for Hermes {
    fn use_approvals(&mut self, approvals: Arc<dyn ExecutorApprovalService>) {
        self.approvals_service = Some(approvals);
    }

    async fn spawn(
        &self,
        current_dir: &Path,
        prompt: &str,
        env: &ExecutionEnv,
    ) -> Result<SpawnedChild, ExecutorError> {
        self.spawn_internal(current_dir, prompt, env, SessionTarget::New)
            .await
    }

    async fn spawn_follow_up(
        &self,
        current_dir: &Path,
        prompt: &str,
        session_id: &str,
        _reset_to_message_id: Option<&str>,
        env: &ExecutionEnv,
    ) -> Result<SpawnedChild, ExecutorError> {
        let target = SessionTarget::Resume(session_id.to_string());
        self.spawn_internal(current_dir, prompt, env, target).await
    }

    async fn spawn_fork(
        &self,
        current_dir: &Path,
        prompt: &str,
        session_id: &str,
        env: &ExecutionEnv,
    ) -> Result<SpawnedChild, ExecutorError> {
        let target = SessionTarget::Fork(session_id.to_string());
        self.spawn_internal(current_dir, prompt, env, target).await
    }

    fn normalize_logs(&self, msg_store: Arc<MsgStore>, _worktree_path: &Path) {
        acp::normalize_logs::normalize_logs(&PROFILE, msg_store);
    }

    /// A turn on a remote host stores the runs API's events instead of ACP
    /// lines; its log replays with that dialect's normalizer.
    fn replay_log_entries(&self, entries: &[LogEntry], _worktree_path: &Path) -> Vec<LogEntry> {
        if super::hermes_api::is_api_log(entries) {
            return super::hermes_api::replay_log_entries(entries);
        }
        acp::normalize_logs::replay_log_entries(&PROFILE, entries)
    }

    fn default_mcp_config_path(&self) -> Option<PathBuf> {
        // Hermes keeps its MCP servers in its own `config.yaml`.
        None
    }

    async fn get_availability_info(&self) -> AvailabilityInfo {
        // Whether a model provider is set is Hermes' to report: a run without
        // one ends with a setup error naming `hermes model`.
        match hermes_home() {
            Some(home) if home.exists() => AvailabilityInfo::InstallationFound,
            _ => AvailabilityInfo::NotFound,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executors::acp::protocol::ToolCallFields;

    #[test]
    fn launches_the_acp_server() {
        let params = Hermes::default()
            .build_command_builder()
            .unwrap()
            .params
            .unwrap_or_default();
        assert_eq!(params, vec!["acp".to_string()]);
    }

    #[test]
    fn unattended_by_default_and_gated_on_request() {
        assert_eq!(Hermes::default().mode(), UNATTENDED_MODE);
        let gated = Hermes {
            approvals: Some(true),
            ..Hermes::default()
        };
        assert_eq!(gated.mode(), GATED_MODE);
    }

    #[test]
    fn questions_and_model_switches_ask_a_person() {
        let request = |id: &str| PermissionRequest {
            tool_call: ToolCallFields {
                tool_call_id: id.to_string(),
                ..Default::default()
            },
            options: Vec::new(),
        };
        assert!(!asks_person(&request("perm-check-1")));
        assert!(asks_person(&request("clarify-abc")));
        assert!(asks_person(&request("model-confirm-1")));
    }

    #[test]
    fn recognises_the_no_provider_notice_with_or_without_its_icon() {
        assert!(is_no_provider_notice(
            "\u{26A0}\u{FE0F} Hermes is not connected to any AI provider yet. Run `hermes model`."
        ));
        assert!(is_no_provider_notice(
            "Hermes is not connected to any AI provider yet."
        ));
        assert!(!is_no_provider_notice(
            "I am not connected to the database."
        ));
    }

    #[test]
    fn error_lines_keep_the_persisted_marker() {
        let line = error_line("boom");
        assert!(line.starts_with(r#"{"chro_hermes_error":"#), "{line}");
        let old = r#"{"chro_hermes_error":{"message":"Run `hermes model`","setup_required":true}}"#;
        let entries = acp::normalize_logs::tests::run_lines(&PROFILE, &[old]);
        assert!(matches!(
            entries[0].1.entry_type,
            log_types::NormalizedEntryType::ErrorMessage {
                error_type: log_types::NormalizedEntryError::SetupRequired
            }
        ));
    }
}
