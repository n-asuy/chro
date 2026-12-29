//! Codex executor implementation for OpenAI's Codex agent.
//!
//! This module provides the integration with OpenAI's Codex CLI agent through
//! the `codex app-server` JSON-RPC interface.

use crate::agent_spec::AgentExecutionExt;
pub mod client;
pub mod jsonrpc;
pub mod mcp_approval;
pub mod normalize_logs;
pub mod session;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use codex_app_server_protocol::{
    AskForApproval as CodexAskForApproval, SandboxMode as CodexSandboxMode,
};
use derivative::Derivative;
use events::MsgStore;
use log_types::LogEntry;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use strum_macros::AsRefStr;
use ts_rs::TS;

use self::{
    client::{AppServerClient, LogWriter, ThreadForkRequest, ThreadStartRequest},
    normalize_logs::normalize_logs,
};
use crate::{
    approvals::ExecutorApprovalService,
    cli_manifest,
    command::{CmdOverrides, CommandBuildError, CommandBuilder, CommandParts, apply_overrides},
    env::{EnvPolicy, ExecutionEnv},
    executors::{
        AppendPrompt, AvailabilityInfo, CancellationToken, ExecutorError, OutcomeSender,
        RunOutcome, SpawnedChild, StandardCodingAgentExecutor, TurnReport,
    },
    session_title,
    spawn::{StdioPlan, spawn_agent},
    stdout_dup::create_stdout_pipe_writer,
};

/// Returns the Codex home directory.
///
/// Resolved from the Codex CLI manifest (`CODEX_HOME` env var, otherwise
/// `~/.codex`). Returns `None` when the user has no home directory.
pub fn codex_home() -> Option<PathBuf> {
    crate::BaseCodingAgent::Codex.spec().config_home()
}

/// Query without starting a thread or sending a prompt. The process is killed
/// on timeout/cancellation and never leaves a helper server behind.
pub async fn list_model_pages() -> Result<Vec<Value>, ExecutorError> {
    let mut child = spawn_agent(
        CommandBuilder::for_manifest(&cli_manifest::CODEX)
            .extend_params(["app-server"])
            .build_initial()?,
        None,
        EnvPolicy::helper(),
        StdioPlan::rpc_helper(),
    )
    .await?;
    let client = AppServerClient::new(
        LogWriter::new(tokio::io::sink()),
        None,
        false,
        CancellationToken::new(),
    );
    let (outcome, _) = OutcomeSender::channel();
    let peer = jsonrpc::JsonRpcPeer::spawn(
        child.inner().stdin.take().expect("piped stdin"),
        child.inner().stdout.take().expect("piped stdout"),
        client.clone(),
        outcome,
    );
    client.connect(peer);
    let result = async {
        client.initialize().await?;
        let mut pages = Vec::new();
        let mut cursor = None;
        loop {
            let page = client.list_models(cursor.clone()).await?;
            let next = page
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_owned);
            pages.push(page);
            if next.is_none() {
                break;
            }
            if next == cursor || pages.len() >= 100 {
                return Err(ExecutorError::Io(std::io::Error::other(
                    "invalid model pagination",
                )));
            }
            cursor = next;
        }
        Ok(pages)
    }
    .await;
    let _ = child.kill().await;
    let _ = child.wait().await;
    result
}

fn fork_params_from(thread_id: String, params: ThreadStartRequest) -> ThreadForkRequest {
    ThreadForkRequest {
        thread_id,
        start: ThreadStartRequest {
            // A fork inherits the source thread's history, so it does not ask
            // for extended history to be persisted again.
            persist_extended_history: false,
            ..params
        },
        exclude_turns: true,
    }
}

/// Sandbox policy modes for Codex
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, TS, JsonSchema, AsRefStr)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum SandboxMode {
    Auto,
    ReadOnly,
    WorkspaceWrite,
    DangerFullAccess,
}

/// Determines when the user is consulted to approve Codex actions.
///
/// - `UnlessTrusted`: Read-only commands are auto-approved. Everything else will
///   ask the user to approve.
/// - `OnFailure`: All commands run in a restricted sandbox initially. If a
///   command fails, the user is asked to approve execution without the sandbox.
/// - `OnRequest`: The model decides when to ask the user for approval.
/// - `Never`: Commands never ask for approval. Commands that fail in the
///   restricted sandbox are not retried.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, TS, JsonSchema, AsRefStr)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum AskForApproval {
    UnlessTrusted,
    OnFailure,
    OnRequest,
    Never,
}

/// Reasoning effort for the underlying model, shared by Codex
/// (`model_reasoning_effort`) and Claude Code (`--effort`). Each model supports
/// a subset: `ultra` is Codex-only, and the desktop picker only offers the
/// levels a model advertises.
pub use agent_identity::ReasoningEffort;

/// Model reasoning summary style
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, TS, JsonSchema, AsRefStr)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum ReasoningSummary {
    Auto,
    Concise,
    Detailed,
    None,
}

/// Format for model reasoning summaries
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, TS, JsonSchema, AsRefStr)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum ReasoningSummaryFormat {
    None,
    Experimental,
}

#[derive(Derivative, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[derivative(Debug, PartialEq)]
pub struct Codex {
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

    #[serde(skip)]
    #[ts(skip)]
    #[derivative(Debug = "ignore", PartialEq = "ignore")]
    approvals: Option<Arc<dyn ExecutorApprovalService>>,
}

/// Flags chro passes to `codex` itself. Model, sandbox and approvals travel
/// over the app-server protocol, so only the launch flags are reserved.
pub(crate) const RESERVED_LAUNCH_FLAGS: &[&str] = &["--oss"];

impl Codex {
    /// Apply after the configured profile, including on follow-up turns.
    pub fn restrict_to_review(&mut self) {
        self.sandbox = Some(SandboxMode::ReadOnly);
        self.ask_for_approval = Some(AskForApproval::Never);
        self.include_apply_patch_tool = Some(false);
    }

    /// Arguments of the one-shot call that titles a session: no saved thread,
    /// no writes, and little reasoning, on the model the person already uses
    /// (a small model is not available to every account). Every argument is
    /// free of shell metacharacters because a Windows batch shim forwards them
    /// through the command interpreter.
    fn title_params(&self) -> Vec<&'static str> {
        let mut params = vec![
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            "-c",
            "model_reasoning_effort=low",
        ];
        if self.oss.unwrap_or(false) {
            params.push("--oss");
        }
        params
    }

    fn build_command_builder(&self) -> Result<CommandBuilder, CommandBuildError> {
        let mut builder = CommandBuilder::for_manifest(&cli_manifest::CODEX);
        builder = builder.extend_params(["app-server"]);
        if self.oss.unwrap_or(false) {
            builder = builder.extend_params(["--oss"]);
        }

        apply_overrides(builder, &self.cmd)
    }

    fn build_new_conversation_params(&self, cwd: &Path) -> ThreadStartRequest {
        let sandbox = match self.sandbox.as_ref() {
            None | Some(SandboxMode::Auto) => Some(CodexSandboxMode::WorkspaceWrite),
            Some(SandboxMode::ReadOnly) => Some(CodexSandboxMode::ReadOnly),
            Some(SandboxMode::WorkspaceWrite) => Some(CodexSandboxMode::WorkspaceWrite),
            Some(SandboxMode::DangerFullAccess) => Some(CodexSandboxMode::DangerFullAccess),
        };

        let approval_policy = match self.ask_for_approval.as_ref() {
            None if matches!(self.sandbox.as_ref(), None | Some(SandboxMode::Auto)) => {
                Some(CodexAskForApproval::OnRequest)
            }
            None => None,
            Some(AskForApproval::UnlessTrusted) => Some(CodexAskForApproval::UnlessTrusted),
            Some(AskForApproval::OnFailure) => Some(CodexAskForApproval::OnFailure),
            Some(AskForApproval::OnRequest) => Some(CodexAskForApproval::OnRequest),
            Some(AskForApproval::Never) => Some(CodexAskForApproval::Never),
        };

        let mut config = self.build_config_overrides();
        if !matches!(approval_policy, None | Some(CodexAskForApproval::Never)) {
            let overrides = config.get_or_insert_with(HashMap::new);
            overrides.insert(
                "features.default_mode_request_user_input".to_string(),
                Value::Bool(true),
            );
            overrides.insert(
                "suppress_unstable_features_warning".to_string(),
                Value::Bool(true),
            );
        }

        ThreadStartRequest {
            model: self.model.clone(),
            cwd: Some(cwd.to_string_lossy().to_string()),
            approval_policy,
            sandbox,
            config,
            base_instructions: self.base_instructions.clone(),
            model_provider: self.model_provider.clone(),
            developer_instructions: self.developer_instructions.clone(),
            persist_extended_history: true,
        }
    }

    fn build_config_overrides(&self) -> Option<HashMap<String, Value>> {
        let mut overrides = HashMap::new();

        if let Some(effort) = &self.model_reasoning_effort {
            overrides.insert(
                "model_reasoning_effort".to_string(),
                Value::String(effort.as_ref().to_string()),
            );
        }

        if let Some(summary) = &self.model_reasoning_summary {
            overrides.insert(
                "model_reasoning_summary".to_string(),
                Value::String(summary.as_ref().to_string()),
            );
        }

        if let Some(format) = &self.model_reasoning_summary_format
            && format != &ReasoningSummaryFormat::None
        {
            overrides.insert(
                "model_reasoning_summary_format".to_string(),
                Value::String(format.as_ref().to_string()),
            );
        }

        if let Some(include_apply_patch_tool) = self.include_apply_patch_tool {
            overrides.insert(
                "include_apply_patch_tool".to_string(),
                Value::Bool(include_apply_patch_tool),
            );
        }

        if let Some(compact_prompt) = &self.compact_prompt {
            overrides.insert(
                "compact_prompt".to_string(),
                Value::String(compact_prompt.clone()),
            );
        }

        if let Some(profile) = &self.profile {
            overrides.insert("profile".to_string(), Value::String(profile.clone()));
        }

        if overrides.is_empty() {
            None
        } else {
            Some(overrides)
        }
    }

    async fn spawn(
        &self,
        current_dir: &Path,
        prompt: &str,
        env: &ExecutionEnv,
        command_parts: CommandParts,
        resume_session: Option<&str>,
    ) -> Result<SpawnedChild, ExecutorError> {
        let combined_prompt = self.append_prompt.combine_prompt(prompt);
        let mut child = spawn_agent(
            command_parts,
            Some(current_dir),
            codex_policy(EnvPolicy::session(env)),
            StdioPlan::piped(),
        )
        .await?;

        let child_stdout = child.inner().stdout.take().ok_or_else(|| {
            ExecutorError::Io(std::io::Error::other("Codex app server missing stdout"))
        })?;
        let child_stdin = child.inner().stdin.take().ok_or_else(|| {
            ExecutorError::Io(std::io::Error::other("Codex app server missing stdin"))
        })?;

        let new_stdout = create_stdout_pipe_writer(&mut child)?;
        let (outcome, outcome_rx) = OutcomeSender::channel();

        let mut params = self.build_new_conversation_params(current_dir);
        if let Some(service) = &self.approvals
            && service.has_policy().await?
            && !matches!(params.approval_policy, Some(CodexAskForApproval::Never))
        {
            params.approval_policy = Some(CodexAskForApproval::UnlessTrusted);
            params.sandbox = Some(CodexSandboxMode::ReadOnly);
        }
        let resume_session = resume_session.map(|s| s.to_string());
        let auto_approve = matches!(
            (&self.sandbox, &self.ask_for_approval),
            (Some(SandboxMode::DangerFullAccess), None)
        );
        let approvals = self.approvals.clone();
        let cancel = CancellationToken::new();
        let cancel_for_client = cancel.clone();
        tokio::spawn(async move {
            let log_writer = LogWriter::new(new_stdout);
            if let Err(err) = Self::launch_codex_app_server(
                params,
                resume_session,
                combined_prompt,
                child_stdout,
                child_stdin,
                log_writer.clone(),
                outcome.clone(),
                approvals,
                auto_approve,
                cancel_for_client,
            )
            .await
            {
                match &err {
                    ExecutorError::Io(io_err)
                        if io_err.kind() == std::io::ErrorKind::BrokenPipe =>
                    {
                        return;
                    }
                    ExecutorError::AuthRequired(message) => {
                        log_writer
                            .log_raw(&normalize_logs::Error::auth_required(message.clone()).raw())
                            .await
                            .ok();
                    }
                    _ => {
                        tracing::error!("Codex spawn error: {}", err);
                        log_writer
                            .log_raw(&normalize_logs::Error::launch_error(err.to_string()).raw())
                            .await
                            .ok();
                    }
                }
                outcome.report(RunOutcome::Failed {
                    reason: err.to_string(),
                });
            }
        });

        Ok(SpawnedChild {
            child: child.into(),
            report: TurnReport::Protocol(outcome_rx),
            cancel: Some(cancel),
            stop_grace: None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn launch_codex_app_server(
        conversation_params: ThreadStartRequest,
        resume_session: Option<String>,
        combined_prompt: String,
        child_stdout: tokio::process::ChildStdout,
        child_stdin: tokio::process::ChildStdin,
        log_writer: LogWriter,
        outcome: OutcomeSender,
        approvals: Option<Arc<dyn ExecutorApprovalService>>,
        auto_approve: bool,
        cancel: CancellationToken,
    ) -> Result<(), ExecutorError> {
        let client = AppServerClient::new(log_writer, approvals, auto_approve, cancel);
        let rpc_peer =
            jsonrpc::JsonRpcPeer::spawn(child_stdin, child_stdout, client.clone(), outcome);
        client.connect(rpc_peer);
        client.initialize().await?;
        let auth_status = client.get_auth_status().await?;
        if auth_status.auth_method.is_none() {
            return Err(ExecutorError::AuthRequired(
                "Codex authentication required".to_string(),
            ));
        }
        match resume_session {
            None => {
                let params = conversation_params;
                let response = client.new_conversation(params).await?;
                let conversation_id = response.thread.id;
                client.register_session(&conversation_id).await?;
                client
                    .send_user_message(conversation_id, combined_prompt)
                    .await?;
            }
            Some(session_id) => {
                let response = client
                    .fork_conversation(fork_params_from(session_id, conversation_params))
                    .await?;
                tracing::debug!("forked Codex thread, response {:?}", response);
                let conversation_id = response.thread.id;
                client.register_session(&conversation_id).await?;
                client
                    .send_user_message(conversation_id, combined_prompt)
                    .await?;
            }
        }
        Ok(())
    }
}

#[async_trait]
impl StandardCodingAgentExecutor for Codex {
    fn use_approvals(&mut self, approvals: Arc<dyn ExecutorApprovalService>) {
        self.approvals = Some(approvals);
    }

    async fn spawn(
        &self,
        current_dir: &Path,
        prompt: &str,
        env: &ExecutionEnv,
    ) -> Result<SpawnedChild, ExecutorError> {
        let command_parts = self.build_command_builder()?.build_initial()?;
        let env = env.clone().with_profile(&self.cmd);
        self.spawn(current_dir, prompt, &env, command_parts, None)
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
        let command_parts = self.build_command_builder()?.build_follow_up(&[])?;
        let env = env.clone().with_profile(&self.cmd);
        self.spawn(current_dir, prompt, &env, command_parts, Some(session_id))
            .await
    }

    fn normalize_logs(&self, msg_store: Arc<MsgStore>, worktree_path: &Path) {
        normalize_logs(msg_store, worktree_path);
    }

    fn replay_log_entries(&self, entries: &[LogEntry], worktree_path: &Path) -> Vec<LogEntry> {
        normalize_logs::replay_log_entries(entries, worktree_path)
    }

    fn default_mcp_config_path(&self) -> Option<PathBuf> {
        crate::BaseCodingAgent::Codex.spec().mcp_config_path()
    }

    async fn generate_session_name(
        &self,
        request: &str,
        env: &ExecutionEnv,
    ) -> Result<Option<session_title::SessionName>, ExecutorError> {
        let command = CommandBuilder::for_manifest(&cli_manifest::CODEX)
            .extend_params(self.title_params())
            .build_initial()?;
        session_title::generate(
            command,
            codex_policy(EnvPolicy::shared(&env.clone().with_profile(&self.cmd))),
            request,
        )
        .await
    }

    async fn generate_commit_message(
        &self,
        request: &str,
        env: &ExecutionEnv,
    ) -> Result<Option<String>, ExecutorError> {
        let command = CommandBuilder::for_manifest(&cli_manifest::CODEX)
            .extend_params(self.title_params())
            .build_initial()?;
        crate::commit_message::generate(
            command,
            codex_policy(EnvPolicy::shared(&env.clone().with_profile(&self.cmd))),
            request,
        )
        .await
    }

    async fn get_availability_info(&self) -> AvailabilityInfo {
        if let Some(timestamp) = codex_home()
            .and_then(|home| std::fs::metadata(home.join("auth.json")).ok())
            .and_then(|m| m.modified().ok())
            .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
        {
            return AvailabilityInfo::LoginDetected {
                last_auth_timestamp: timestamp,
            };
        }

        let mcp_config_found = self
            .default_mcp_config_path()
            .map(|p| p.exists())
            .unwrap_or(false);

        let installation_indicator_found = codex_home()
            .map(|home| home.join("version.json").exists())
            .unwrap_or(false);

        if mcp_config_found || installation_indicator_found {
            AvailabilityInfo::InstallationFound
        } else {
            AvailabilityInfo::NotFound
        }
    }
}

/// The environment every Codex process chro starts runs in: quiet output,
/// then the run's own variables.
fn codex_policy(policy: EnvPolicy) -> EnvPolicy {
    policy.defaults(&[
        ("NODE_NO_WARNINGS", "1"),
        ("NO_COLOR", "1"),
        ("RUST_LOG", "error"),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_flag_chro_passes_is_reserved() {
        let codex: Codex = serde_json::from_str(r#"{"oss":true}"#).unwrap();
        let params = codex
            .build_command_builder()
            .unwrap()
            .params
            .unwrap_or_default();
        for flag in params.iter().filter(|p| p.starts_with('-')) {
            assert!(
                RESERVED_LAUNCH_FLAGS.contains(&flag.as_str()),
                "`{flag}` is passed by chro but not reserved"
            );
        }
    }

    #[test]
    fn reasoning_effort_uses_the_cli_wire_names() {
        let all = [
            (ReasoningEffort::Low, "low"),
            (ReasoningEffort::Medium, "medium"),
            (ReasoningEffort::High, "high"),
            (ReasoningEffort::Xhigh, "xhigh"),
            (ReasoningEffort::Max, "max"),
            (ReasoningEffort::Ultra, "ultra"),
            (ReasoningEffort::Persistent, "persistent"),
        ];
        for (effort, wire) in all {
            assert_eq!(effort.as_ref(), wire);
            assert_eq!(serde_json::to_value(&effort).unwrap(), wire);
            assert_eq!(
                serde_json::from_value::<ReasoningEffort>(wire.into()).unwrap(),
                effort
            );
        }
    }

    #[test]
    fn shared_review_restricts_both_new_and_resumed_threads() {
        let mut codex: Codex = serde_json::from_str("{}").unwrap();
        codex.sandbox = Some(SandboxMode::DangerFullAccess);
        codex.restrict_to_review();
        let params = codex.build_new_conversation_params(std::path::Path::new("/repo"));
        let fork = fork_params_from(
            "prior".into(),
            codex.build_new_conversation_params(std::path::Path::new("/repo")),
        );
        for wire in [
            serde_json::to_value(params).unwrap(),
            serde_json::to_value(fork).unwrap(),
        ] {
            assert_eq!(wire["sandbox"], "read-only");
            assert_eq!(wire["approvalPolicy"], "never");
        }
    }

    #[test]
    fn title_call_is_a_read_only_one_shot_that_leaves_no_thread() {
        let codex: Codex = serde_json::from_str("{}").unwrap();
        let params = codex.title_params();
        assert_eq!(params.first(), Some(&"exec"));
        assert!(params.contains(&"--ephemeral"));
        assert!(params.windows(2).any(|w| w == ["--sandbox", "read-only"]));
        assert!(!params.contains(&"--oss"));
        // A Windows batch shim rejects any of these characters in argv.
        for param in &params {
            assert!(
                !param.contains(['&', '|', '<', '>', '^', '"', '%', '!', '\r', '\n']),
                "unsafe for the command interpreter: {param}"
            );
        }

        let local: Codex = serde_json::from_str(r#"{"oss":true}"#).unwrap();
        assert!(local.title_params().contains(&"--oss"));
    }

    #[test]
    fn astra_effort_reaches_the_follow_up_thread_with_history() {
        let codex: Codex =
            serde_json::from_str(r#"{"model":"gpt-6.3-astra","model_reasoning_effort":"high"}"#)
                .unwrap();
        let params = codex.build_new_conversation_params(Path::new("/tmp"));
        let fork = fork_params_from("prior-thread".into(), params);
        let wire = serde_json::to_value(fork).unwrap();
        assert_eq!(wire["threadId"], "prior-thread");
        assert_eq!(wire["config"]["model_reasoning_effort"], "high");
        assert_eq!(wire["model"], "gpt-6.3-astra");
    }

    #[test]
    fn fork_params_preserve_model_override() {
        let params = ThreadStartRequest {
            model: Some("gpt-5.6-terra".to_string()),
            persist_extended_history: true,
            ..Default::default()
        };

        let fork = fork_params_from("thread-1".to_string(), params);

        assert_eq!(fork.thread_id, "thread-1");
        assert_eq!(fork.start.model.as_deref(), Some("gpt-5.6-terra"));
        assert!(fork.exclude_turns);
        // A fork inherits the source thread's history rather than re-persisting it.
        assert!(!fork.start.persist_extended_history);
    }
}
