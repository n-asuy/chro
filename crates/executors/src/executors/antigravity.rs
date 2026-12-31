//! Antigravity CLI (`agy`) executor.
//!
//! Antigravity runs as `agy acp`, its Agent Client Protocol server, driven by
//! chro's ACP client ([`acp`]): each run starts one process, opens a new
//! session or resumes the one it follows up, sends one prompt and ends when
//! the prompt's response arrives. The server
//!
//! - asks before every edit and command (`session/request_permission`) in
//!   its `default` mode, which chro selects: an unattended run allows each
//!   request, a gated one routes it through chro's approval flow;
//! - resumes any of its conversations, including those of the print-mode
//!   runs chro made before (`agy --print`), so their sessions continue;
//! - takes the model as `session/set_model` with the ids `agy models` lists;
//! - cannot branch a conversation (`session/fork` is not offered), so this
//!   agent does not advertise [`super::BaseAgentCapability::SessionFork`].
//!
//! Runs recorded in print mode still replay, through [`print_log`].

use crate::agent_spec::AgentExecutionExt;
pub mod models;
mod print_log;
mod tools;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use derivative::Derivative;
use events::MsgStore;
use log_types::{LogEntry, NormalizedEntryError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ts_rs::TS;

use crate::{
    approvals::ExecutorApprovalService,
    cli_manifest,
    command::{CmdOverrides, CommandBuildError, CommandBuilder, apply_overrides},
    env::{EnvPolicy, ExecutionEnv},
    executors::{
        AppendPrompt, AvailabilityInfo, ExecutorError, SpawnedChild, StandardCodingAgentExecutor,
        acp::{
            self, AcpError, AcpProfile, Approvals, Configure, SessionSetting, SessionTarget, Turn,
            client::AcpClient, protocol::RpcError,
        },
    },
    spawn::{StdioPlan, spawn_agent},
};

/// The mode in which the server asks before edits and commands, so every
/// one of them reaches chro.
const ASKING_MODE: &str = "default";

/// ACP's error code for a request that needs the person to sign in.
const AUTH_REQUIRED: i64 = -32000;

/// How chro reads Antigravity's side of ACP.
pub static PROFILE: AcpProfile = AcpProfile {
    name: crate::BaseCodingAgent::Antigravity.label(),
    session_id_key: "chro_antigravity_session_id",
    error_key: crate::agent_spec::AgentSpec::for_agent(crate::BaseCodingAgent::Antigravity)
        .error_dialect
        .marker()
        .expect("ACP error marker"),
    launch_hint: "Check that `agy acp` starts in a terminal.",
    update_hint: "Update it with `agy update`.",
    // Questions (`ask_question`) arrive as ACP form elicitations
    // (`elicitation/create`), not `session/request_permission`.
    asks_person: |_| false,
    form_elicitation: true,
    render_tool: tools::render,
    stderr_error,
    classify_error,
};

/// The CLI reports fatal errors on stderr behind a stable `error:` marker
/// (`Error:` on a few paths, such as a launch flag it does not know); every
/// other stderr line is diagnostics.
fn stderr_error(line: &str) -> Option<AcpError> {
    let trimmed = line.trim();
    let message = trimmed
        .strip_prefix("error:")
        .or_else(|| trimmed.strip_prefix("Error:"))?
        .trim();
    (!message.is_empty()).then(|| classified(message))
}

fn classify_error(_client: &AcpClient, error: &RpcError) -> Option<AcpError> {
    if error.code == AUTH_REQUIRED {
        return Some(AcpError::setup_required(
            "Antigravity is signed out. Run `agy` in a terminal to sign in.",
        ));
    }
    let message = error.describe();
    let error = classified(&message);
    (error.kind != NormalizedEntryError::Other).then_some(error)
}

fn classified(message: &str) -> AcpError {
    AcpError {
        message: message.to_string(),
        kind: error_kind(message),
    }
}

/// What kind of failure an Antigravity error message reports.
fn error_kind(message: &str) -> NormalizedEntryError {
    let lowered = message.to_lowercase();
    if lowered.contains("authentication") || lowered.contains("log in") || lowered.contains("login")
    {
        NormalizedEntryError::SetupRequired
    } else if lowered.contains("quota")
        || lowered.contains("rate limit")
        || lowered.contains("resource_exhausted")
        || lowered.contains("resource exhausted")
    {
        NormalizedEntryError::ApiError
    } else {
        NormalizedEntryError::Other
    }
}

/// The marker line for an error chro raised around an Antigravity run.
pub fn error_line(message: &str) -> String {
    crate::BaseCodingAgent::Antigravity
        .spec()
        .error_line(message)
}

/// The CLI's config home (`~/.gemini/antigravity-cli`).
pub fn antigravity_home() -> Option<PathBuf> {
    crate::BaseCodingAgent::Antigravity.spec().config_home()
}

/// Antigravity CLI agent configuration.
#[derive(Derivative, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
#[derivative(Debug, PartialEq)]
pub struct Antigravity {
    /// Extra text appended to the prompt.
    #[serde(default)]
    pub append_prompt: AppendPrompt,
    /// Model id as listed by `agy models` (e.g. `gemini-4-neon-high`). The
    /// id already names the reasoning level, so there is no separate effort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Route edits and commands through chro's approval flow instead of
    /// allowing them. Defaults to unattended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approvals: Option<bool>,
    /// Command overrides.
    #[serde(flatten)]
    #[ts(skip)]
    #[schemars(skip)]
    pub cmd: CmdOverrides,

    #[serde(skip)]
    #[ts(skip)]
    #[schemars(skip)]
    #[derivative(Debug = "ignore", PartialEq = "ignore")]
    approvals_service: Option<Arc<dyn ExecutorApprovalService>>,
}

/// chro starts `agy acp` with no flags of its own.
pub(crate) const RESERVED_LAUNCH_FLAGS: &[&str] = &[];

impl Antigravity {
    fn auto_approve(&self) -> bool {
        !self.approvals.unwrap_or(false)
    }

    fn build_command_builder(&self) -> Result<CommandBuilder, CommandBuildError> {
        let builder =
            CommandBuilder::for_manifest(&cli_manifest::ANTIGRAVITY).extend_params(["acp"]);
        apply_overrides(builder, &self.cmd)
    }

    /// The session settings of a run: the asking mode, then the model when
    /// one is chosen. A model the account does not offer fails the run with
    /// the ones it does, rather than running another. A session opened
    /// without a model list means the server could not fetch the account's
    /// models, where it rejects every id as unknown: the run fails as a
    /// retryable service error instead.
    fn configure(&self) -> Configure {
        let model = self.model.clone();
        Box::new(move |opened: &Value| {
            let mut settings = vec![SessionSetting::optional(
                "session/set_mode",
                json!({ "modeId": ASKING_MODE }),
            )];
            if let Some(model) = model {
                let offered = offered_models(opened);
                if offered.is_empty() {
                    return Err(AcpError::api(format!(
                        "Antigravity could not load its models, so `{model}` cannot be selected. It could not reach Google; check the network connection and send again."
                    )));
                }
                if !offered.contains(&model.as_str()) {
                    return Err(AcpError::other(format!(
                        "Antigravity does not offer the model `{model}`. Choose one of: {}.",
                        offered.join(", ")
                    )));
                }
                settings.push(SessionSetting::required(
                    "session/set_model",
                    json!({ "modelId": model }),
                ));
            }
            Ok(settings)
        })
    }

    async fn spawn_internal(
        &self,
        current_dir: &Path,
        prompt: &str,
        env: &ExecutionEnv,
        target: SessionTarget,
    ) -> Result<SpawnedChild, ExecutorError> {
        let env = env.clone().with_profile(&self.cmd);
        let child = spawn_agent(
            self.build_command_builder()?.build_initial()?,
            Some(current_dir),
            EnvPolicy::session(&env).defaults(&[("NO_COLOR", "1")]),
            StdioPlan::piped(),
        )
        .await?;

        acp::start(
            &PROFILE,
            child,
            Approvals {
                service: self.approvals_service.clone(),
                auto_approve: self.auto_approve(),
            },
            Turn {
                cwd: current_dir.to_path_buf(),
                prompt: self.append_prompt.combine_prompt(prompt),
                target,
                configure: self.configure(),
            },
        )
    }
}

/// The model ids a session's open response offers
/// (`models.availableModels[].modelId`).
fn offered_models(opened: &Value) -> Vec<&str> {
    opened
        .pointer("/models/availableModels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|model| model.get("modelId").and_then(Value::as_str))
        .collect()
}

#[async_trait]
impl StandardCodingAgentExecutor for Antigravity {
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
        _current_dir: &Path,
        _prompt: &str,
        _session_id: &str,
        _env: &ExecutionEnv,
    ) -> Result<SpawnedChild, ExecutorError> {
        Err(ExecutorError::FollowUpNotSupported(
            "Antigravity CLI cannot fork a conversation".to_string(),
        ))
    }

    fn normalize_logs(&self, msg_store: Arc<MsgStore>, _worktree_path: &Path) {
        acp::normalize_logs::normalize_logs(&PROFILE, msg_store);
    }

    fn replay_log_entries(&self, entries: &[LogEntry], _worktree_path: &Path) -> Vec<LogEntry> {
        if print_log::is_print_log(entries) {
            print_log::replay_log_entries(entries)
        } else {
            acp::normalize_logs::replay_log_entries(&PROFILE, entries)
        }
    }

    fn default_mcp_config_path(&self) -> Option<PathBuf> {
        crate::BaseCodingAgent::Antigravity.spec().mcp_config_path()
    }

    /// The CLI keeps its sign-in in the OS keychain and has no status
    /// command, so chro can only tell that it has been set up here; a
    /// signed-out run reports that it needs a sign-in itself.
    async fn get_availability_info(&self) -> AvailabilityInfo {
        match antigravity_home() {
            Some(home) if home.exists() => AvailabilityInfo::InstallationFound,
            _ => AvailabilityInfo::NotFound,
        }
    }
}

#[cfg(test)]
mod tests {
    use log_types::NormalizedEntryType;

    use super::*;

    fn settings(agent: &Antigravity, opened: Value) -> Result<Vec<SessionSetting>, AcpError> {
        (agent.configure())(&opened)
    }

    fn opened_with(models: &[&str]) -> Value {
        let models: Vec<Value> = models
            .iter()
            .map(|id| json!({ "modelId": id, "name": id }))
            .collect();
        json!({ "sessionId": "s", "models": { "availableModels": models } })
    }

    #[test]
    fn launches_the_acp_server() {
        let params = Antigravity::default()
            .build_command_builder()
            .unwrap()
            .params
            .unwrap_or_default();
        assert_eq!(params, vec!["acp".to_string()]);
    }

    #[test]
    fn user_launch_args_follow_the_subcommand() {
        let mut agent = Antigravity::default();
        agent.cmd.additional_params = Some(vec!["--sandbox".into()]);
        let params = agent.build_command_builder().unwrap().params.unwrap();
        assert_eq!(params, vec!["acp".to_string(), "--sandbox".to_string()]);
    }

    #[test]
    fn unattended_by_default_and_gated_on_request() {
        assert!(Antigravity::default().auto_approve());
        let gated = Antigravity {
            approvals: Some(true),
            ..Antigravity::default()
        };
        assert!(!gated.auto_approve());
    }

    #[test]
    fn every_run_asks_before_edits_and_commands() {
        let settings = settings(&Antigravity::default(), opened_with(&[])).unwrap();
        assert_eq!(
            settings,
            vec![SessionSetting::optional(
                "session/set_mode",
                json!({ "modeId": "default" })
            )]
        );
    }

    #[test]
    fn a_chosen_model_is_required() {
        let agent = Antigravity {
            model: Some("gemini-4-neon-high".into()),
            ..Antigravity::default()
        };
        let settings = settings(&agent, opened_with(&["gemini-4-neon-high"])).unwrap();
        assert_eq!(
            settings.last(),
            Some(&SessionSetting::required(
                "session/set_model",
                json!({ "modelId": "gemini-4-neon-high" })
            ))
        );
    }

    #[test]
    fn a_model_the_account_lacks_fails_with_the_offered_ones() {
        let agent = Antigravity {
            model: Some("gemini-2-old".into()),
            ..Antigravity::default()
        };
        let error = settings(
            &agent,
            opened_with(&["gemini-4-neon-high", "gemini-3.8-flash-low"]),
        )
        .unwrap_err();
        assert!(
            error.message.contains("`gemini-2-old`"),
            "{}",
            error.message
        );
        assert!(error.message.contains("gemini-3.8-flash-low"));
    }

    #[test]
    fn a_chosen_model_fails_as_retryable_when_no_models_are_offered() {
        let agent = Antigravity {
            model: Some("gemini-4-carbon-high".into()),
            ..Antigravity::default()
        };
        // Recorded from `agy acp` 1.6.1 with Google unreachable: the opened
        // session has no `models`, and `session/set_model` answers
        // "Unknown model ID" for every id.
        let error = settings(&agent, json!({ "sessionId": "s" })).unwrap_err();
        assert_eq!(error.kind, NormalizedEntryError::ApiError);
        assert!(
            error.message.contains("`gemini-4-carbon-high`"),
            "{}",
            error.message
        );
        assert!(error.message.contains("could not load its models"));
    }

    #[test]
    fn stderr_errors_are_classified() {
        assert_eq!(stderr_error("loading plugins"), None);
        assert_eq!(
            stderr_error("Error: flags provided but not defined: -print-timeout"),
            Some(AcpError::other(
                "flags provided but not defined: -print-timeout"
            ))
        );
        assert_eq!(
            stderr_error("error: authentication required").map(|e| e.kind),
            Some(NormalizedEntryError::SetupRequired)
        );
        assert_eq!(
            stderr_error("error: RESOURCE_EXHAUSTED: quota").map(|e| e.kind),
            Some(NormalizedEntryError::ApiError)
        );
    }

    #[test]
    fn replay_reads_both_log_formats() {
        let agent = Antigravity::default();
        let print = [
            LogEntry::Stdout(
                r#"{"event":"init","conversation_id":"c-1"}"#.to_string(),
            ),
            LogEntry::Stdout(
                r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"from print mode"}}"#
                    .to_string(),
            ),
            LogEntry::Finished,
        ];
        let acp_log = [
            LogEntry::Stdout(acp::session_id_line(&PROFILE, "s-1")),
            LogEntry::Stdout(
                r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"from acp"}}}}"#
                    .to_string(),
            ),
            LogEntry::Finished,
        ];
        for (entries, text, session) in [
            (&print[..], "from print mode", "c-1"),
            (&acp_log[..], "from acp", "s-1"),
        ] {
            let replay = agent.replay_log_entries(entries, Path::new("."));
            assert!(
                replay
                    .iter()
                    .any(|e| matches!(e, LogEntry::SessionId(id) if id == session))
            );
            let patches: Vec<_> = replay
                .iter()
                .filter_map(|e| match e {
                    LogEntry::JsonPatch(patch) => Some(patch),
                    _ => None,
                })
                .collect();
            let entries = log_types::fold_conversation_patches(patches);
            assert!(
                entries.iter().any(|entry| entry.content == text
                    && entry.entry_type == NormalizedEntryType::AssistantMessage),
                "{text} missing"
            );
        }
    }

    #[test]
    fn chro_errors_replay_as_antigravity_errors() {
        let entries = [
            LogEntry::Stdout(error_line("Cloud sign-in expired.")),
            LogEntry::Finished,
        ];
        let replay = Antigravity::default().replay_log_entries(&entries, Path::new("."));
        assert!(
            serde_json::to_string(&replay)
                .unwrap()
                .contains("Cloud sign-in expired.")
        );
    }
}
