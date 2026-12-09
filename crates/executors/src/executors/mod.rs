//! CodingAgent enum with enum_dispatch for type-safe polymorphism.
//!
//! This module provides the `CodingAgent` enum and `StandardCodingAgentExecutor` trait.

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
use sqlx::Type;
use strum_macros::{Display, EnumDiscriminants, EnumString, VariantNames};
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
    process::ExecutionProcess,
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

/// CodingAgent enum with enum_dispatch for trait dispatch.
/// The BaseCodingAgent discriminant is auto-generated.
#[enum_dispatch]
#[derive(
    Debug, Clone, Serialize, Deserialize, PartialEq, TS, Display, EnumDiscriminants, VariantNames,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE")]
#[strum_discriminants(
    name(BaseCodingAgent),
    derive(
        EnumString,
        Hash,
        PartialOrd,
        Ord,
        strum_macros::Display,
        Serialize,
        Deserialize,
        TS,
        Type
    ),
    strum(serialize_all = "SCREAMING_SNAKE_CASE"),
    ts(export),
    serde(rename_all = "SCREAMING_SNAKE_CASE"),
    sqlx(type_name = "TEXT", rename_all = "SCREAMING_SNAKE_CASE")
)]
pub enum CodingAgent {
    ClaudeCode(ClaudeCode),
    Codex(Codex),
    Pi(Pi),
    Gemini(Gemini),
    Grok(Grok),
    Antigravity(Antigravity),
    Hermes(Hermes),
}

impl BaseCodingAgent {
    /// Whether a cloud machine can run this agent: its image carries the
    /// Claude Code, Codex and pi CLIs. Hermes needs the person's own gateway
    /// and Antigravity a desktop install, so both run only on this computer.
    pub fn runs_in_cloud(self) -> bool {
        matches!(self, Self::ClaudeCode | Self::Codex | Self::Pi)
    }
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
        match self {
            Self::ClaudeCode(_) => vec![BaseAgentCapability::SessionFork],
            Self::Codex(_) => vec![
                BaseAgentCapability::SessionFork,
                BaseAgentCapability::SetupHelper,
            ],
            Self::Pi(_) | Self::Hermes(_) => vec![BaseAgentCapability::SessionFork],
            // Gemini has no fork primitive: a follow-up always appends to the
            // resumed session, so branching is not advertised.
            Self::Gemini(_) => vec![],
            Self::Grok(_) => vec![BaseAgentCapability::SessionFork],
            // The CLI cannot branch a conversation.
            Self::Antigravity(_) => Vec::new(),
        }
    }

    pub fn base_agent(&self) -> BaseCodingAgent {
        BaseCodingAgent::from(self)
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

/// Result communicated through the exit signal
#[derive(Debug, Clone, Copy)]
pub enum ExecutorExitResult {
    Success,
    Failure,
}

pub type ExecutorExitSignal = tokio::sync::oneshot::Receiver<ExecutorExitResult>;
pub type CancellationToken = tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub struct SpawnedChild {
    pub child: ExecutionProcess,
    pub exit_signal: Option<ExecutorExitSignal>,
    pub cancel: Option<CancellationToken>,
    /// How long a stopped run waits for `exit_signal` after `cancel` before
    /// the process is terminated. `None` terminates at once. An agent whose
    /// turn outlives its process (Hermes' gateway runs it) needs the time to
    /// cancel the turn itself.
    pub stop_grace: Option<std::time::Duration>,
}

impl From<AsyncGroupChild> for SpawnedChild {
    fn from(child: AsyncGroupChild) -> Self {
        Self {
            child: child.into(),
            exit_signal: None,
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
