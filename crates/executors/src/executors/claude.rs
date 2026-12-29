//! Claude Code agent implementation.
//!
//! Claude runs headlessly via `--print` with stream-json in both directions,
//! keeping execution suitable for unattended and parallel runs without an
//! interactive terminal dependency. A [`control::ControlChannel`] owns the
//! pipes: it sends the prompt, answers the CLI's tool-permission requests
//! (turning `AskUserQuestion` into a chro question), and mirrors the rest of
//! stdout into the log stream [`ClaudeLogProcessor`] reads.

use crate::agent_spec::AgentExecutionExt;
pub(crate) mod control;
mod processor;
mod session_transcript;
pub(crate) use session_transcript::{project_dir_name, projects_dir, transcript_path_in};
pub mod types;

pub use processor::{ClaudeLogProcessor, HistoryStrategy};
pub use types::{
    ApprovalStatus, ClaudeContentBlockDelta, ClaudeContentItem, ClaudeJson, ClaudeMessage,
    ClaudeStreamEvent, ClaudeToolData,
};

use std::{path::Path, sync::Arc};

use async_trait::async_trait;
use derivative::Derivative;
use events::MsgStore;
use log_types::LogEntry;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use ts_rs::TS;

use crate::{
    apply_overrides,
    approvals::ExecutorApprovalService,
    cli_manifest,
    command::{CmdOverrides, CommandBuildError, CommandBuilder},
    env::{EnvPolicy, ExecutionEnv},
    executors::{
        AppendPrompt, AvailabilityInfo, ExecutorError, OutcomeSender, SpawnedChild,
        StandardCodingAgentExecutor, TurnReport, codex::ReasoningEffort,
    },
    session_title,
    spawn::{StdioPlan, spawn_agent},
    stdout_dup::{LogWriter, create_stdout_pipe_writer},
};

/// Output speed for the underlying model. `Fast` maps to Claude Code's fast
/// mode (Anthropic `speed: "fast"`), gated by the installed CLI/model;
/// `Standard` is the default and needs no CLI opt-in.
pub use agent_identity::SpeedMode;

/// Claude Code agent configuration.
#[derive(Derivative, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
#[derivative(Debug, PartialEq)]
pub struct ClaudeCode {
    /// Extra text appended to the prompt.
    #[serde(default)]
    pub append_prompt: AppendPrompt,

    /// Model to use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,

    /// Reasoning effort (`--effort`); unset keeps the model's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<ReasoningEffort>,

    /// Output speed. `Fast` opts into fast mode; unset / `Standard` is default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<SpeedMode>,

    /// Keep Claude from asking multiple-choice questions (`AskUserQuestion`),
    /// so a run never waits on the user.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disable_question_tool: bool,

    /// Command overrides.
    #[serde(flatten)]
    #[ts(skip)]
    #[schemars(skip)]
    pub cmd: CmdOverrides,

    /// Where questions go for an answer (not serialized).
    #[serde(skip)]
    #[ts(skip)]
    #[schemars(skip)]
    #[derivative(Debug = "ignore", PartialEq = "ignore")]
    approvals_service: Option<Arc<dyn ExecutorApprovalService>>,
}

/// Claude Code's built-in multiple-choice question tool.
pub(crate) const QUESTION_TOOL: &str = "AskUserQuestion";

/// Flags chro passes to `claude` itself, on the first turn, on resume and on
/// fork. A user launch argument naming one of them is refused.
pub(crate) const RESERVED_LAUNCH_FLAGS: &[&str] = &[
    "-p",
    "--print",
    "--output-format",
    "--input-format",
    "--permission-prompt-tool",
    "--verbose",
    "--dangerously-skip-permissions",
    "--chrome",
    "--model",
    "--effort",
    "--settings",
    "-r",
    "--resume",
    "--resume-session-at",
    "--fork-session",
    "-c",
    "--continue",
    "--session-id",
];

impl ClaudeCode {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    fn build_command_builder(&self) -> Result<CommandBuilder, CommandBuildError> {
        self.turn_builder(false)
    }
    fn turn_builder(&self, guarded: bool) -> Result<CommandBuilder, CommandBuildError> {
        let mut builder = CommandBuilder::for_manifest(&cli_manifest::CLAUDE).extend_params([
            "--print",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            // Tool-permission requests come to chro over stdio. This is also
            // what makes the CLI offer `AskUserQuestion` in a `--print` run.
            "--permission-prompt-tool",
            "stdio",
            "--verbose",
            // Attaches the browser extension bridge, which the CLI exposes as
            // an MCP server of page-control tools. It is compatible with
            // `--print`: when the extension is absent the server simply fails
            // to connect and the run proceeds without those tools.
            "--chrome",
        ]);

        if guarded {
            builder = builder.extend_params(["--permission-mode", "default"]);
        } else {
            builder = builder.extend_params(["--dangerously-skip-permissions"]);
        }
        if let Some(model) = &self.model {
            builder = builder.extend_params(["--model", model]);
        }

        if let Some(effort) = &self.effort {
            builder = builder.extend_params(["--effort", effort.as_ref()]);
        }

        // Fast mode has no dedicated flag; the CLI reads it from settings
        // (`fastMode: true`), gated by the CLI to capable models (Fable 5.2
        // and Opus). Older CLI/model versions retain standard speed.
        // `--settings` merges with
        // the user's own settings rather than replacing them.
        if self.speed == Some(SpeedMode::Fast) {
            builder = builder.extend_params(["--settings", r#"{"fastMode":true}"#]);
        }

        if self.disable_question_tool {
            builder = builder.extend_params(["--disallowedTools", QUESTION_TOOL]);
        }

        apply_overrides(builder, &self.cmd)
    }

    async fn spawn_internal(
        &self,
        current_dir: &Path,
        prompt: &str,
        env: &ExecutionEnv,
        follow_up_args: Option<&[String]>,
    ) -> Result<SpawnedChild, ExecutorError> {
        let guarded = match &self.approvals_service {
            Some(s) => s.has_policy().await?,
            None => false,
        };
        let builder = self.turn_builder(guarded)?;
        let command_parts = if let Some(args) = follow_up_args {
            builder.build_follow_up(args)?
        } else {
            builder.build_initial()?
        };

        let prompt = self.append_prompt.combine_prompt(prompt);
        let mut child = spawn_agent(
            command_parts,
            Some(current_dir),
            claude_policy(EnvPolicy::session(env)),
            StdioPlan::piped(),
        )
        .await?;

        let child_stdin = child.inner().stdin.take().ok_or_else(|| {
            ExecutorError::Io(std::io::Error::other("claude process missing stdin"))
        })?;
        let child_stdout = child.inner().stdout.take().ok_or_else(|| {
            ExecutorError::Io(std::io::Error::other("claude process missing stdout"))
        })?;
        // The container reads a synthetic stdout; the control channel fills it
        // with everything the CLI prints except control traffic.
        let log = LogWriter::new(create_stdout_pipe_writer(&mut child)?);
        let cancel = CancellationToken::new();
        let (outcome, outcome_rx) = OutcomeSender::channel();
        control::ControlChannel::start(
            child_stdin,
            child_stdout,
            log,
            self.approvals_service.clone(),
            cancel.clone(),
            &prompt,
            outcome,
        );

        Ok(SpawnedChild {
            child: child.into(),
            report: TurnReport::Protocol(outcome_rx),
            cancel: Some(cancel),
            stop_grace: None,
        })
    }
}

#[async_trait]
impl StandardCodingAgentExecutor for ClaudeCode {
    fn use_approvals(&mut self, approvals: Arc<dyn ExecutorApprovalService>) {
        self.approvals_service = Some(approvals);
    }

    async fn spawn(
        &self,
        current_dir: &Path,
        prompt: &str,
        env: &ExecutionEnv,
    ) -> Result<SpawnedChild, ExecutorError> {
        let env = env.clone().with_profile(&self.cmd);
        self.spawn_internal(current_dir, prompt, &env, None).await
    }

    async fn spawn_follow_up(
        &self,
        current_dir: &Path,
        prompt: &str,
        session_id: &str,
        reset_to_message_id: Option<&str>,
        env: &ExecutionEnv,
    ) -> Result<SpawnedChild, ExecutorError> {
        let mut args = vec!["--resume".to_string(), session_id.to_string()];

        if let Some(uuid) = reset_to_message_id {
            args.push("--resume-session-at".to_string());
            args.push(uuid.to_string());
        }

        let env = env.clone().with_profile(&self.cmd);
        self.spawn_internal(current_dir, prompt, &env, Some(&args))
            .await
    }

    /// `--fork-session` makes the resumed conversation write to a new session id
    /// instead of appending to the original, which is what keeps a fork from
    /// mutating the session it branched from.
    ///
    /// `--resume` only resolves ids within the current repo's project-dir
    /// family (verified 2026-07-18: a sibling worktree of the same repo
    /// resolves, an unrelated directory fails with "No conversation found",
    /// surfaced as an opaque `error_during_execution` in stream-json mode). A
    /// fork can legitimately run somewhere the source never did, so the source
    /// session file is copied into the target cwd's project dir first.
    async fn spawn_fork(
        &self,
        current_dir: &Path,
        prompt: &str,
        session_id: &str,
        env: &ExecutionEnv,
    ) -> Result<SpawnedChild, ExecutorError> {
        make_session_visible_from(current_dir, session_id);

        let args = vec![
            "--resume".to_string(),
            session_id.to_string(),
            "--fork-session".to_string(),
        ];

        let env = env.clone().with_profile(&self.cmd);
        self.spawn_internal(current_dir, prompt, &env, Some(&args))
            .await
    }

    fn normalize_logs(&self, msg_store: Arc<MsgStore>, worktree_path: &Path) {
        use log_types::EntryIndexProvider;
        let history = msg_store.history();
        let entry_index = EntryIndexProvider::start_from_history(&history);
        ClaudeLogProcessor::process_logs(
            msg_store,
            worktree_path,
            entry_index,
            HistoryStrategy::Default,
        );
    }

    fn replay_log_entries(&self, entries: &[LogEntry], worktree_path: &Path) -> Vec<LogEntry> {
        ClaudeLogProcessor::normalize_log_entries(entries, &worktree_path.to_string_lossy())
    }

    fn default_mcp_config_path(&self) -> Option<std::path::PathBuf> {
        crate::BaseCodingAgent::ClaudeCode.spec().mcp_config_path()
    }

    async fn generate_session_name(
        &self,
        request: &str,
        env: &ExecutionEnv,
    ) -> Result<Option<session_title::SessionName>, ExecutorError> {
        let command = CommandBuilder::for_manifest(&cli_manifest::CLAUDE)
            .extend_params(TITLE_PARAMS)
            .build_initial()?;
        session_title::generate(
            command,
            claude_policy(EnvPolicy::shared(&env.clone().with_profile(&self.cmd))),
            request,
        )
        .await
    }

    async fn generate_commit_message(
        &self,
        request: &str,
        env: &ExecutionEnv,
    ) -> Result<Option<String>, ExecutorError> {
        let command = CommandBuilder::for_manifest(&cli_manifest::CLAUDE)
            .extend_params(TITLE_PARAMS)
            .build_initial()?;
        crate::commit_message::generate(
            command,
            claude_policy(EnvPolicy::shared(&env.clone().with_profile(&self.cmd))),
            request,
        )
        .await
    }

    async fn get_availability_info(&self) -> AvailabilityInfo {
        let config_path = dirs::home_dir().map(|home| home.join(".claude.json"));
        let config_exists = config_path.as_ref().map(|p| p.exists()).unwrap_or(false);

        if !config_exists {
            return AvailabilityInfo::NotFound;
        }

        // Both ~/.claude.json and Keychain credentials persist after logout,
        // so ask the CLI for its current login state.
        match check_claude_auth_status().await {
            Some(true) => {
                let timestamp = config_path
                    .and_then(|p| std::fs::metadata(p).ok())
                    .and_then(|m| m.modified().ok())
                    .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                AvailabilityInfo::LoginDetected {
                    last_auth_timestamp: timestamp,
                }
            }
            Some(false) | None => AvailabilityInfo::InstallationFound,
        }
    }
}

/// Copy `session_id`'s transcript into `cwd`'s project dir if it lives
/// elsewhere, so a subsequent `--resume` from `cwd` can find it.
///
/// Best-effort on purpose: when the session is already visible (same directory,
/// or a worktree of the same repo) there is nothing to do, and when the file
/// cannot be found the resume itself will produce the error worth reporting.
/// The copy keeps the original session id, so the source file stays untouched
/// and `--fork-session` still allocates a fresh id for the branch.
fn make_session_visible_from(cwd: &Path, session_id: &str) {
    let Some(source) = session_transcript::transcript_path(cwd, session_id) else {
        return;
    };
    let Some(target_dir) = session_transcript::projects_dir()
        .map(|dir| dir.join(session_transcript::project_dir_name(cwd)))
    else {
        return;
    };
    if source.parent() == Some(target_dir.as_path()) {
        return;
    }
    let target = target_dir.join(format!("{session_id}.jsonl"));
    if let Err(err) = std::fs::create_dir_all(&target_dir)
        .and_then(|_| std::fs::copy(&source, &target).map(|_| ()))
    {
        tracing::warn!(
            session_id,
            source = %source.display(),
            target = %target_dir.display(),
            error = %err,
            "failed to copy session transcript for fork; resume may not resolve"
        );
    } else {
        tracing::info!(
            session_id,
            target = %target_dir.display(),
            "copied session transcript so the fork can resume it here"
        );
    }
}

/// Flags of the one-shot call that titles a session: the small model, plain
/// text out, nothing of the person's setup loaded (so no hooks run), no saved
/// session and no tools. Every flag is free of shell metacharacters because a
/// Windows batch shim forwards them through the command interpreter.
const TITLE_PARAMS: [&str; 8] = [
    "--print",
    "--output-format",
    "text",
    "--model",
    "haiku",
    "--safe-mode",
    "--no-session-persistence",
    "--tools=",
];

/// The environment every Claude process chro starts runs in: the parent's
/// minus the nesting markers, the headless settings, then the run's own
/// variables so an explicit profile override wins.
fn claude_policy(policy: EnvPolicy) -> EnvPolicy {
    let mut policy = policy
        .without_inherited("CLAUDECODE")
        .without_inherited_prefix("CLAUDE_CODE_")
        .defaults(headless_harness_env());
    if let Some(path) = build_claude_path_env() {
        policy = policy.set("PATH", path);
    }
    policy
}

/// Fixed environment for headless (`--print`) execution, applied on every
/// spawn after the inherited environment and before profile overrides.
///
/// - `CLAUDE_CODE_DISABLE_BACKGROUND_TASKS`: under `--print` there is no
///   "re-invoke the agent when a background task finishes" — the process ends
///   with the turn, and the CLI kills its background tasks on exit. An agent
///   that backgrounds a long job and yields to await it therefore ends the run
///   as a success mid-work, with the awaited job dead. Disabling the
///   capability (which also covers the CLI auto-backgrounding long foreground
///   commands) forces long jobs to run in the foreground, where the CLI keeps
///   the turn open and emits `tool_progress` heartbeats.
/// - `MCP_TOOL_TIMEOUT`: an unset timeout is infinite, so bound hanging MCP
///   tool calls.
/// - `NO_COLOR`: keep stream output free of ANSI noise.
fn headless_harness_env() -> &'static [(&'static str, &'static str)] {
    &[
        ("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1"),
        ("MCP_TOOL_TIMEOUT", "60000"),
        ("NO_COLOR", "1"),
    ]
}

/// Run `claude auth status` with a timeout and return the `loggedIn` value.
///
/// Resolves the binary through the shared layered resolver (the same path the
/// CLI-status pulldown and execution use) and normalizes it for the host, so a
/// Windows `.cmd` shim is invoked via the command interpreter instead of the
/// bare `claude` name — which `CreateProcessW` cannot launch and which bypasses
/// the resolver's PATH discovery.
async fn check_claude_auth_status() -> Option<bool> {
    let mut policy = EnvPolicy::helper();
    if let Some(path) = build_claude_path_env() {
        policy = policy.set("PATH", path);
    }
    let query = async {
        spawn_agent(
            CommandBuilder::for_manifest(&cli_manifest::CLAUDE)
                .extend_params(["auth", "status"])
                .build_initial()
                .ok()?,
            None,
            policy,
            StdioPlan::output(),
        )
        .await
        .ok()?
        .wait_with_output()
        .await
        .ok()
    };
    let output = tokio::time::timeout(std::time::Duration::from_secs(5), query)
        .await
        .ok()??;

    if !output.status.success() {
        return Some(false);
    }
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    json.get("loggedIn")?.as_bool()
}

fn build_claude_path_env() -> Option<String> {
    let sep = if cfg!(windows) { ';' } else { ':' };
    let mut combined = String::new();
    for dir in cli_manifest::manifest_path_dirs(&cli_manifest::CLAUDE) {
        if !combined.is_empty() {
            combined.push(sep);
        }
        combined.push_str(&dir.to_string_lossy());
    }
    if let Ok(current) = std::env::var("PATH")
        && !current.is_empty()
    {
        if !combined.is_empty() {
            combined.push(sep);
        }
        combined.push_str(&current);
    }
    if combined.is_empty() {
        None
    } else {
        Some(combined)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(claude: &ClaudeCode) -> Vec<String> {
        claude
            .build_command_builder()
            .unwrap()
            .params
            .unwrap_or_default()
    }

    #[test]
    fn every_flag_chro_passes_is_reserved() {
        let claude = ClaudeCode {
            model: Some("opus".to_string()),
            effort: Some(ReasoningEffort::High),
            speed: Some(SpeedMode::Fast),
            disable_question_tool: true,
            ..Default::default()
        };
        for flag in params(&claude).iter().filter(|p| p.starts_with('-')) {
            if flag == "--disallowedTools" {
                // Users may disable other tools; only the question tool is
                // theirs to toggle in settings, and that is refused separately.
                assert!(
                    crate::validate_launch_args(
                        crate::BaseCodingAgent::ClaudeCode,
                        "--disallowedTools AskUserQuestion"
                    )
                    .is_err()
                );
                continue;
            }
            assert!(
                RESERVED_LAUNCH_FLAGS.contains(&flag.as_str()),
                "`{flag}` is passed by chro but not reserved"
            );
        }
    }

    #[test]
    fn talks_stream_json_with_permission_requests_over_stdio() {
        let params = params(&ClaudeCode::default());
        assert!(
            params
                .windows(2)
                .any(|w| w == ["--input-format", "stream-json"])
        );
        assert!(
            params
                .windows(2)
                .any(|w| w == ["--output-format", "stream-json"])
        );
        assert!(
            params
                .windows(2)
                .any(|w| w == ["--permission-prompt-tool", "stdio"]),
            "AskUserQuestion is only offered with stdio permission prompts: {params:?}"
        );
        assert!(!params.iter().any(|p| p == "--disallowedTools"));
    }

    #[test]
    fn disabling_the_question_tool_disallows_it() {
        let claude = ClaudeCode {
            disable_question_tool: true,
            ..Default::default()
        };
        assert!(
            params(&claude)
                .windows(2)
                .any(|w| w == ["--disallowedTools", QUESTION_TOOL])
        );
    }

    #[test]
    fn claude_policy_strips_nesting_markers_and_keeps_profile_overrides() {
        let mut env = ExecutionEnv::new(crate::env::RepoContext::default(), false, String::new());
        env.insert("NO_COLOR", "0");
        let policy = claude_policy(EnvPolicy::session(&env));
        let mut command = process::tokio_command("claude");
        policy.apply(&mut command);
        let vars: std::collections::HashMap<_, _> = command.as_std().get_envs().collect();
        assert_eq!(vars.get(std::ffi::OsStr::new("CLAUDECODE")), Some(&None));
        assert_eq!(
            vars.get(std::ffi::OsStr::new("NO_COLOR")),
            Some(&Some(std::ffi::OsStr::new("0")))
        );
    }

    #[test]
    fn headless_env_disables_background_tasks() {
        let env: std::collections::HashMap<&str, &str> =
            headless_harness_env().iter().copied().collect();
        // Yielding a turn while a background task runs ends the process (and
        // the CLI kills the task on exit) under `--print`, so the capability
        // must be off entirely; see the fn doc for the failure it prevents.
        assert_eq!(env.get("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS"), Some(&"1"));
        assert_eq!(env.get("MCP_TOOL_TIMEOUT"), Some(&"60000"));
        assert_eq!(env.get("NO_COLOR"), Some(&"1"));
    }

    #[test]
    fn command_builder_uses_headless_stream_json_flags() {
        let params = ClaudeCode::default()
            .build_command_builder()
            .unwrap()
            .params
            .unwrap_or_default();
        assert!(params.contains(&"--print".to_string()));
        assert!(params.contains(&"--output-format".to_string()));
        assert!(params.contains(&"stream-json".to_string()));
        assert!(params.contains(&"--verbose".to_string()));
        assert!(params.contains(&"--dangerously-skip-permissions".to_string()));
    }

    #[test]
    fn title_call_is_a_tool_less_one_shot_that_leaves_no_session() {
        for flag in [
            "--print",
            "--safe-mode",
            "--no-session-persistence",
            "--tools=",
        ] {
            assert!(TITLE_PARAMS.contains(&flag), "missing {flag}");
        }
        assert!(TITLE_PARAMS.windows(2).any(|w| w == ["--model", "haiku"]));
        // The run's own flags must not leak in: the call may not act.
        assert!(!TITLE_PARAMS.contains(&"--dangerously-skip-permissions"));
        // A Windows batch shim rejects any of these characters in argv.
        for param in TITLE_PARAMS {
            assert!(
                !param.contains(['&', '|', '<', '>', '^', '"', '%', '!', '\r', '\n']),
                "unsafe for the command interpreter: {param}"
            );
            assert!(!param.is_empty());
        }
    }

    #[test]
    fn command_builder_enables_browser_extension_bridge() {
        let params = ClaudeCode::default()
            .build_command_builder()
            .unwrap()
            .params
            .unwrap_or_default();
        assert!(
            params.contains(&"--chrome".to_string()),
            "browser extension bridge must be enabled: {params:?}"
        );
    }

    #[test]
    fn command_includes_model_override() {
        let claude = ClaudeCode {
            model: Some("claude-sonnet-4-20250514".to_string()),
            ..ClaudeCode::default()
        };
        let params = claude
            .build_command_builder()
            .unwrap()
            .params
            .unwrap_or_default();
        assert!(
            params
                .windows(2)
                .any(|w| w == ["--model", "claude-sonnet-4-20250514"]),
            "model override must be passed: {params:?}"
        );
    }

    #[test]
    fn fast_speed_opts_into_fast_mode_settings() {
        let claude = ClaudeCode {
            speed: Some(SpeedMode::Fast),
            ..Default::default()
        };
        let params = claude
            .build_command_builder()
            .unwrap()
            .params
            .unwrap_or_default();
        assert!(
            params
                .windows(2)
                .any(|w| w == ["--settings", r#"{"fastMode":true}"#]),
            "fast speed must enable fast mode via settings: {params:?}"
        );
    }

    #[test]
    fn effort_is_passed_to_the_cli() {
        let claude = ClaudeCode {
            effort: Some(ReasoningEffort::Xhigh),
            ..Default::default()
        };
        let params = claude
            .build_command_builder()
            .unwrap()
            .params
            .unwrap_or_default();
        assert!(
            params.windows(2).any(|w| w == ["--effort", "xhigh"]),
            "effort override must be passed: {params:?}"
        );
    }

    #[test]
    fn unset_effort_leaves_the_cli_default() {
        let params = ClaudeCode::default()
            .build_command_builder()
            .unwrap()
            .params
            .unwrap_or_default();
        assert!(
            !params.iter().any(|p| p == "--effort"),
            "unset effort must not pass --effort: {params:?}"
        );
    }

    #[test]
    fn standard_speed_adds_no_settings() {
        for speed in [None, Some(SpeedMode::Standard)] {
            let claude = ClaudeCode {
                speed,
                ..Default::default()
            };
            let params = claude
                .build_command_builder()
                .unwrap()
                .params
                .unwrap_or_default();
            assert!(
                !params.iter().any(|p| p == "--settings"),
                "standard speed must not inject settings: {params:?}"
            );
        }
    }
}
