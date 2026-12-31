pub mod agent_spec;
pub mod approvals;
pub mod cli_manifest;
pub mod cli_resolver;
pub mod cli_status;
pub mod command;
pub mod commit_message;
pub mod env;
pub mod executors;
pub mod launch_args;
pub mod logs;
pub mod mcp_config;
pub mod normalization;
pub mod process;
pub mod profile;
#[cfg(unix)]
pub mod sandbox;
pub mod session_files;
pub mod session_title;
pub mod shell;
pub mod spawn;
pub mod stdout_dup;

pub use executors::{
    AppendPrompt, AvailabilityInfo, BaseAgentCapability, BaseCodingAgent, CodingAgent,
    CodingAgentKind, ExecutorError, OutcomeReceiver, OutcomeSender, RunOutcome, SpawnedChild,
    StandardCodingAgentExecutor, TurnReport,
};

pub use command::{CmdOverrides, CommandBuildError, CommandBuilder, CommandParts, apply_overrides};
pub use env::{ExecutionEnv, RepoContext};
pub use executors::antigravity::Antigravity;
pub use executors::antigravity::models::{
    AntigravityModelOption, list_available_models as list_antigravity_models,
};
pub use executors::claude::ClaudeCode;
pub use executors::claude::ClaudeLogProcessor;
pub use executors::claude::{ApprovalStatus, ClaudeContentItem, ClaudeJson};
pub use executors::codex::{
    AskForApproval, Codex, ReasoningEffort, ReasoningSummary, ReasoningSummaryFormat, SandboxMode,
};
pub use executors::gemini::Gemini;
pub use executors::grok::Grok;
pub use executors::hermes::Hermes;
pub use executors::pi::auth::{
    PiCredentialInfo, delete_credential as delete_pi_credential,
    list_credentials as list_pi_credentials, set_api_key as set_pi_api_key,
};
pub use executors::pi::models::{PiModelOption, list_available_models as list_pi_models};
pub use executors::pi::{Pi, ThinkingLevel};
pub use launch_args::{
    LaunchArgsError, reserved_launch_flags, supports_question_tool, validate_launch_args,
};
pub use mcp_config::{
    LoadedMcpConfig, McpConfig, McpConfigError, McpConfigPayload, SavedMcpConfig, load_mcp_config,
    save_mcp_config,
};
pub use process::{ExecutionProcess, ProcessExit};
pub use profile::{
    ExecutorConfig, ExecutorConfigs, ExecutorInstallInfo, ExecutorInstallStatusResult,
    ExecutorProfileId, McpServerStatus, McpStatusResult, ProfileError, canonical_variant_key,
    check_mcp_status, get_install_status_all, to_default_variant,
};

pub use approvals::{
    ExecutorApprovalError, ExecutorApprovalService, NoopExecutorApprovalService, QuestionStatus,
};

pub use agent_spec::AgentExecutionExt;
