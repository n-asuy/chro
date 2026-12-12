//! CodingAgent enum with enum_dispatch for type-safe polymorphism.
//!
//! This module provides the `CodingAgent` enum and `StandardCodingAgentExecutor` trait.

use crate::agent_spec::AgentExecutionExt;
pub mod acp;
pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod gemini;
pub mod grok;
pub mod hermes;
pub mod hermes_api;
pub mod pi;

use std::{path::Path, sync::Arc};

use async_trait::async_trait;
use command_group::AsyncGroupChild;
use enum_dispatch::enum_dispatch;
use events::MsgStore;
use log_types::LogEntry;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use strum_macros::{Display, VariantNames};
use thiserror::Error;
use ts_rs::TS;

use crate::{
    approvals::ExecutorApprovalService,
    command::CommandBuildError,
    env::ExecutionEnv,
    executors::{
        antigravity::Antigravity, claude::ClaudeCode, codex::Codex, gemini::Gemini, grok::Grok,
        hermes::Hermes, pi::Pi,
    },
    process::{ExecutionProcess, ProcessExit},
    profile::ExecutorConfig,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, TS)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[ts(export)]
pub enum BaseAgentCapability {
    SessionFork,
    SetupHelper,
}

fn format_executable_not_found(program: &str, install_hint: Option<&str>) -> String {
    match install_hint {
        Some(hint) => format!("Executable `{program}` not found. {hint}"),
        None => format!("Executable `{program}` not found in PATH"),
    }
}

#[derive(Debug, Error)]
pub enum ExecutorError {
    #[error("Follow-up is not supported: {0}")]
    FollowUpNotSupported(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("Unknown executor type: {0}")]
    UnknownExecutorType(String),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    TomlSerialize(#[from] toml::ser::Error),
    #[error(transparent)]
    TomlDeserialize(#[from] toml::de::Error),
    #[error(transparent)]
    ExecutorApprovalError(#[from] crate::approvals::ExecutorApprovalError),
    #[error(transparent)]
    CommandBuild(#[from] CommandBuildError),
    #[error("{}", format_executable_not_found(.program, .install_hint.as_deref()))]
    ExecutableNotFound {
        program: String,
        install_hint: Option<String>,
    },
    #[error("Setup helper not supported")]
    SetupHelperNotSupported,
    #[error("Auth required: {0}")]
    AuthRequired(String),
    #[error(
        "Windows batch argument contains an unsafe character (one of & | < > ^ \" % ! CR LF): {0}"
    )]
    UnsafeWindowsBatchArguments(String),
}

pub use agent_identity::BaseCodingAgent;

/// Executor implementations keyed by the shared agent identity.
#[enum_dispatch]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, TS, Display, VariantNames)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE")]
pub enum CodingAgent {
    ClaudeCode(ClaudeCode),
    Codex(Codex),
    Pi(Pi),
    Gemini(Gemini),
    Grok(Grok),
    Antigravity(Antigravity),
    Hermes(Hermes),
}

impl Default for CodingAgent {
    fn default() -> Self {
        CodingAgent::ClaudeCode(ClaudeCode::default())
    }
}

impl CodingAgent {
    pub fn supports_mcp(&self) -> bool {
        self.default_mcp_config_path().is_some()
    }

    pub fn capabilities(&self) -> Vec<BaseAgentCapability> {
        self.base_agent().capabilities()
    }

    pub fn base_agent(&self) -> BaseCodingAgent {
        match self {
            Self::ClaudeCode(_) => BaseCodingAgent::ClaudeCode,
            Self::Codex(_) => BaseCodingAgent::Codex,
            Self::Pi(_) => BaseCodingAgent::Pi,
            Self::Gemini(_) => BaseCodingAgent::Gemini,
            Self::Grok(_) => BaseCodingAgent::Grok,
            Self::Antigravity(_) => BaseCodingAgent::Antigravity,
            Self::Hermes(_) => BaseCodingAgent::Hermes,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "SCREAMING_SNAKE_CASE")]
#[ts(export)]
pub enum AvailabilityInfo {
    LoginDetected { last_auth_timestamp: i64 },
    InstallationFound,
    NotFound,
}

impl AvailabilityInfo {
    pub fn is_available(&self) -> bool {
        matches!(
            self,
            AvailabilityInfo::LoginDetected { .. } | AvailabilityInfo::InstallationFound
        )
    }
}

/// How a turn ended.
///
/// An executor reports `Succeeded`, `Failed` or `Cancelled` when its own
/// protocol says so. It reports nothing when the process ends before the
/// protocol has spoken (end of output, a read error, a crash); the runtime
/// then records the process's end as `Crashed`. Nothing is ever assumed to
/// have succeeded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunOutcome {
    Succeeded,
    /// The agent's protocol reported the turn as failed.
    Failed {
        reason: String,
    },
    /// The turn was stopped on request.
    Cancelled,
    /// The process ended before its protocol reported how the turn ended.
    Crashed {
        exit: ProcessExit,
    },
}

impl RunOutcome {
    /// The outcome of a one-shot CLI, whose exit status is its protocol: a
    /// clean exit succeeded, an exit code failed, and a signal is a crash.
    pub fn from_exit_status(exit: ProcessExit) -> Self {
        match (exit.code, &exit.signal) {
            (Some(0), _) => Self::Succeeded,
            (Some(code), _) => Self::Failed {
                reason: format!("The agent exited with code {code}."),
            },
            (None, _) => Self::Crashed { exit },
        }
    }
}

pub type OutcomeReceiver = tokio::sync::oneshot::Receiver<RunOutcome>;

/// Reports a turn's outcome once. The first report wins and later ones are
/// ignored. When every sender is dropped without a report the receiver
/// closes, which means the protocol never decided.
#[derive(Clone)]
pub struct OutcomeSender {
    inner: Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<RunOutcome>>>>,
}

impl OutcomeSender {
    pub fn channel() -> (Self, OutcomeReceiver) {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        (
            Self {
                inner: Arc::new(std::sync::Mutex::new(Some(sender))),
            },
            receiver,
        )
    }

    pub fn report(&self, outcome: RunOutcome) {
        let sender = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(sender) = sender {
            let _ = sender.send(outcome);
        }
    }
}

/// How the runtime learns how a turn ended.
#[derive(Debug)]
pub enum TurnReport {
    /// The agent's protocol reports it on this channel.
    Protocol(OutcomeReceiver),
    /// A one-shot CLI with no terminal event: its exit status is the outcome
    /// (see [`RunOutcome::from_exit_status`]).
    ExitStatus,
}

/// Mirror a child's stdout into the synthetic stream the runtime reads, and
/// report the turn's outcome from the first line `outcome_of` recognizes as
/// ending it. Output that ends without one reports nothing.
pub(crate) fn report_from_stdout(
    child: &mut AsyncGroupChild,
    agent: &str,
    outcome_of: fn(&str) -> Option<RunOutcome>,
) -> Result<OutcomeReceiver, ExecutorError> {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let stdout = child.inner().stdout.take().ok_or_else(|| {
        ExecutorError::Io(std::io::Error::other(format!(
            "{agent} process missing stdout"
        )))
    })?;
    let log =
        crate::stdout_dup::LogWriter::new(crate::stdout_dup::create_stdout_pipe_writer(child)?);
    let (outcome, receiver) = OutcomeSender::channel();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if log.log_raw(&line).await.is_err() {
                break;
            }
            if let Some(ended) = outcome_of(&line) {
                outcome.report(ended);
            }
        }
    });
    Ok(receiver)
}

pub type CancellationToken = tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub struct SpawnedChild {
    pub child: ExecutionProcess,
    pub report: TurnReport,
    pub cancel: Option<CancellationToken>,
    /// How long a stopped run waits for the turn to end after `cancel`
    /// before the process is terminated. `None` terminates at once. An agent
    /// whose turn outlives its process (Hermes' gateway runs it) needs the
    /// time to cancel the turn itself.
    pub stop_grace: Option<std::time::Duration>,
}

impl From<AsyncGroupChild> for SpawnedChild {
    fn from(child: AsyncGroupChild) -> Self {
        Self {
            child: child.into(),
            report: TurnReport::ExitStatus,
            cancel: None,
            stop_grace: None,
        }
    }
}

#[allow(
    clippy::double_must_use,
    reason = "async_trait generates must_use on an already must-use boxed future"
)]
#[async_trait]
#[enum_dispatch(CodingAgent)]
pub trait StandardCodingAgentExecutor {
    fn apply_overrides(&mut self, _executor_config: &ExecutorConfig) {}

    fn use_approvals(&mut self, _approvals: Arc<dyn ExecutorApprovalService>) {}

    async fn spawn(
        &self,
        current_dir: &Path,
        prompt: &str,
        env: &ExecutionEnv,
    ) -> Result<SpawnedChild, ExecutorError>;

    async fn spawn_follow_up(
        &self,
        current_dir: &Path,
        prompt: &str,
        session_id: &str,
        reset_to_message_id: Option<&str>,
        env: &ExecutionEnv,
    ) -> Result<SpawnedChild, ExecutorError>;

    /// Continue `session_id`'s conversation in a *new* session, leaving the
    /// original untouched.
    ///
    /// The default resumes in place, which is right for agents whose follow-up
    /// already branches (codex copies its rollout every turn) and is the closest
    /// available behaviour for those that cannot branch at all. Agents that keep
    /// writing to the resumed session must override this, or a fork would
    /// silently append to its source.
    async fn spawn_fork(
        &self,
        current_dir: &Path,
        prompt: &str,
        session_id: &str,
        env: &ExecutionEnv,
    ) -> Result<SpawnedChild, ExecutorError> {
        self.spawn_follow_up(current_dir, prompt, session_id, None, env)
            .await
    }

    async fn spawn_review(
        &self,
        current_dir: &Path,
        prompt: &str,
        session_id: Option<&str>,
        env: &ExecutionEnv,
    ) -> Result<SpawnedChild, ExecutorError> {
        match session_id {
            Some(id) => {
                self.spawn_follow_up(current_dir, prompt, id, None, env)
                    .await
            }
            None => self.spawn(current_dir, prompt, env).await,
        }
    }

    fn normalize_logs(&self, raw_logs_event_store: Arc<MsgStore>, worktree_path: &Path);

    /// Synchronously replay persisted log entries from the database into normalized
    /// `LogEntry::JsonPatch` entries suitable for streaming to the UI.
    /// Used for history replay after server restart (no live MsgStore available).
    fn replay_log_entries(&self, entries: &[LogEntry], worktree_path: &Path) -> Vec<LogEntry>;

    fn default_mcp_config_path(&self) -> Option<std::path::PathBuf>;

    /// A title and an icon for the session that `request` opens, written by
    /// a small model this agent's CLI can reach in a one-shot call that is
    /// separate from the run (see [`crate::session_title`]). `Ok(None)` when
    /// the agent has no such call or the model returned nothing usable.
    async fn generate_session_name(
        &self,
        _request: &str,
        _env: &ExecutionEnv,
    ) -> Result<Option<crate::session_title::SessionName>, ExecutorError> {
        Ok(None)
    }

    /// A commit proposal from a bounded prompt, without tools or a saved session.
    async fn generate_commit_message(
        &self,
        _request: &str,
        _env: &ExecutionEnv,
    ) -> Result<Option<String>, ExecutorError> {
        Ok(None)
    }

    async fn get_availability_info(&self) -> AvailabilityInfo {
        let config_files_found = self
            .default_mcp_config_path()
            .is_some_and(|path| path.exists());

        if config_files_found {
            AvailabilityInfo::InstallationFound
        } else {
            AvailabilityInfo::NotFound
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, TS, JsonSchema, Default)]
#[serde(transparent)]
pub struct AppendPrompt(pub Option<String>);

impl AppendPrompt {
    pub fn get(&self) -> Option<String> {
        self.0.clone()
    }

    pub fn combine_prompt(&self, prompt: &str) -> String {
        match self {
            AppendPrompt(Some(value)) => format!("{prompt}{value}"),
            AppendPrompt(None) => prompt.to_string(),
        }
    }
}

pub type CodingAgentKind = BaseCodingAgent;

#[cfg(test)]
mod cloud_support_tests {
    use super::BaseCodingAgent;
    use crate::agent_spec::AgentExecutionExt;

    #[test]
    fn only_the_agents_in_the_cloud_image_run_in_cloud() {
        let in_cloud: Vec<_> = [
            BaseCodingAgent::ClaudeCode,
            BaseCodingAgent::Codex,
            BaseCodingAgent::Pi,
            BaseCodingAgent::Antigravity,
            BaseCodingAgent::Hermes,
            BaseCodingAgent::Gemini,
            BaseCodingAgent::Grok,
        ]
        .into_iter()
        .filter(|agent| agent.runs_in_cloud())
        .collect();
        assert_eq!(
            in_cloud,
            [
                BaseCodingAgent::ClaudeCode,
                BaseCodingAgent::Codex,
                BaseCodingAgent::Pi
            ]
        );
    }
}

#[cfg(test)]
mod session_fork_tests {
    use super::BaseCodingAgent;
    use crate::agent_spec::AgentExecutionExt;

    /// Antigravity's ACP server offers no `session/fork` and Gemini's CLI has
    /// no fork flag: forking either has to carry a digest, or the first turn
    /// fails (Antigravity) or appends to the source session (Gemini).
    #[test]
    fn only_agents_with_a_fork_primitive_fork_sessions() {
        let forking: Vec<_> = [
            BaseCodingAgent::ClaudeCode,
            BaseCodingAgent::Codex,
            BaseCodingAgent::Pi,
            BaseCodingAgent::Gemini,
            BaseCodingAgent::Grok,
            BaseCodingAgent::Antigravity,
            BaseCodingAgent::Hermes,
        ]
        .into_iter()
        .filter(|agent| agent.forks_sessions())
        .collect();
        assert_eq!(
            forking,
            [
                BaseCodingAgent::ClaudeCode,
                BaseCodingAgent::Codex,
                BaseCodingAgent::Pi,
                BaseCodingAgent::Grok,
                BaseCodingAgent::Hermes,
            ]
        );
    }
}
