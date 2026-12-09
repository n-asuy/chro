//! Grok CLI agent implementation.
//!
//! Grok runs headlessly via `--single <prompt> --output-format
//! streaming-messages-json`, which emits the same NDJSON dialect as Claude
//! Code's `stream-json` (`system`/`assistant`/`user`/`result` lines plus
//! Anthropic Messages `stream_event`s). The stream is therefore normalized by
//! [`ClaudeLogProcessor`]; Grok's built-in tool names and typed shell results
//! are recognized there as a dialect. Sessions resume with `--resume` and fork
//! with `--resume --fork-session`, both verified against grok 1.0.5.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use events::MsgStore;
use log_types::LogEntry;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{
    apply_overrides,
    approvals::ExecutorApprovalService,
    cli_manifest,
    command::{CmdOverrides, CommandBuildError, CommandBuilder},
    env::ExecutionEnv,
    executors::{
        AppendPrompt, AvailabilityInfo, ExecutorError, SpawnedChild, StandardCodingAgentExecutor,
        claude::{ClaudeLogProcessor, HistoryStrategy},
        codex::ReasoningEffort,
    },
    spawn::Invocation,
};

/// Returns the Grok CLI config directory (`GROK_HOME`, else `~/.grok`).
pub fn grok_home() -> Option<PathBuf> {
    cli_manifest::resolve_home(&cli_manifest::GROK)
}

/// Grok CLI agent configuration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS, JsonSchema)]
pub struct Grok {
    /// Extra text appended to the prompt.
    #[serde(default)]
    pub append_prompt: AppendPrompt,

    /// Model id (e.g. `grok-4.6`). Defaults to the CLI's configured model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,

    /// Reasoning effort (`low` … `xhigh`), same scale as Codex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,

    /// Command overrides.
    #[serde(flatten)]
    #[ts(skip)]
    #[schemars(skip)]
    pub cmd: CmdOverrides,
}

/// Flags managed by the headless executor, including resume and fork.
pub(crate) const RESERVED_LAUNCH_FLAGS: &[&str] = &[
    "--single",
    "-p",
    "--output-format",
    "--include-partial-messages",
    "--permission-mode",
    "--verbatim",
    "--model",
    "--reasoning-effort",
    "--resume",
    "--fork-session",
];

impl Grok {
    fn build_command_builder(&self) -> Result<CommandBuilder, CommandBuildError> {
        let mut builder = CommandBuilder::for_manifest(&cli_manifest::GROK).extend_params([
            "--output-format",
            "streaming-messages-json",
            // Text and thinking deltas, so the UI streams instead of waiting
            // for whole messages.
            "--include-partial-messages",
            // Headless runs have no approval channel; mirror the other
            // executors' unattended defaults.
            "--permission-mode",
            "bypassPermissions",
            // Send the prompt as written rather than parsing it for slash
            // commands.
            "--verbatim",
        ]);

        if let Some(model) = &self.model {
            builder = builder.extend_params(["--model", model]);
        }
        if let Some(effort) = &self.reasoning_effort {
            builder = builder.extend_params(["--reasoning-effort", effort.as_ref()]);
        }

        apply_overrides(builder, &self.cmd)
    }

    async fn spawn_internal(
        &self,
        current_dir: &Path,
        prompt: &str,
        env: &ExecutionEnv,
        follow_up_args: &[String],
    ) -> Result<SpawnedChild, ExecutorError> {
        // The prompt travels on argv: `--single` is the CLI's only headless
        // entry point and it does not read stdin. Grok ships as a native
        // binary on every platform, so the Windows batch-shim guard that keeps
        // free text out of argv for npm-installed CLIs does not apply.
        let prompt = self.append_prompt.combine_prompt(prompt);
        let mut args = follow_up_args.to_vec();
        args.push("--single".to_string());
        args.push(prompt);

        let command_parts = self.build_command_builder()?.build_follow_up(&args)?;
        let Invocation {
            program: program_path,
            args,
        } = command_parts.into_resolved().await?;

        tracing::info!(
            program = %program_path.display(),
            current_dir = %current_dir.display(),
            is_follow_up = !follow_up_args.is_empty(),
            "[Grok::spawn_internal] spawning headless grok --single"
        );

        let mut process = process::tokio_command(&program_path);
        process
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .current_dir(current_dir)
            .args(&args)
            .env("NO_COLOR", "1");
        env.apply_to_command(&mut process);

        let child = process::group(&mut process).spawn()?;

        Ok(SpawnedChild {
            child: child.into(),
            exit_signal: None,
            cancel: None,
            stop_grace: None,
        })
    }
}

#[async_trait]
impl StandardCodingAgentExecutor for Grok {
    fn use_approvals(&mut self, _approvals: Arc<dyn ExecutorApprovalService>) {}

    async fn spawn(
        &self,
        current_dir: &Path,
        prompt: &str,
        env: &ExecutionEnv,
    ) -> Result<SpawnedChild, ExecutorError> {
        let env = env.clone().with_profile(&self.cmd);
        self.spawn_internal(current_dir, prompt, &env, &[]).await
    }

    async fn spawn_follow_up(
        &self,
        current_dir: &Path,
        prompt: &str,
        session_id: &str,
        _reset_to_message_id: Option<&str>,
        env: &ExecutionEnv,
    ) -> Result<SpawnedChild, ExecutorError> {
        let args = vec!["--resume".to_string(), session_id.to_string()];
        let env = env.clone().with_profile(&self.cmd);
        self.spawn_internal(current_dir, prompt, &env, &args).await
    }

    /// `--fork-session` continues the conversation under a fresh session id,
    /// leaving the source session untouched.
    async fn spawn_fork(
        &self,
        current_dir: &Path,
        prompt: &str,
        session_id: &str,
        env: &ExecutionEnv,
    ) -> Result<SpawnedChild, ExecutorError> {
        let args = vec![
            "--resume".to_string(),
            session_id.to_string(),
            "--fork-session".to_string(),
        ];
        let env = env.clone().with_profile(&self.cmd);
        self.spawn_internal(current_dir, prompt, &env, &args).await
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

    /// MCP servers live under `[mcp_servers.<name>]` in the CLI's config.
    fn default_mcp_config_path(&self) -> Option<PathBuf> {
        grok_home().map(|home| home.join("config.toml"))
    }

    async fn get_availability_info(&self) -> AvailabilityInfo {
        let Some(home) = grok_home() else {
            return AvailabilityInfo::NotFound;
        };

        if let Some(timestamp) = grok_logged_in_timestamp(&home.join("auth.json")) {
            return AvailabilityInfo::LoginDetected {
                last_auth_timestamp: timestamp,
            };
        }

        if home.exists() {
            AvailabilityInfo::InstallationFound
        } else {
            AvailabilityInfo::NotFound
        }
    }
}

/// Return the auth.json mtime when Grok holds at least one credential. The
/// file is keyed by auth issuer, so an empty object means "installed but not
/// signed in".
fn grok_logged_in_timestamp(auth_path: &Path) -> Option<i64> {
    let contents = std::fs::read_to_string(auth_path).ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&contents).ok()?;
    let has_credential = parsed.as_object().is_some_and(|map| !map.is_empty());
    if !has_credential {
        return None;
    }
    std::fs::metadata(auth_path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|elapsed| elapsed.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(grok: &Grok) -> Vec<String> {
        grok.build_command_builder()
            .unwrap()
            .params
            .unwrap_or_default()
    }

    #[test]
    fn every_flag_chro_passes_is_reserved() {
        let agent = Grok {
            model: Some("test-model".into()),
            reasoning_effort: Some(ReasoningEffort::High),
            ..Default::default()
        };
        for flag in params(&agent).iter().filter(|arg| arg.starts_with('-')) {
            assert!(
                RESERVED_LAUNCH_FLAGS.contains(&flag.as_str()),
                "`{flag}` is passed by chro but not reserved"
            );
        }
    }

    #[test]
    fn command_builder_uses_claude_compatible_headless_stream() {
        let params = params(&Grok::default());
        assert!(
            params
                .windows(2)
                .any(|w| w == ["--output-format", "streaming-messages-json"])
        );
        assert!(params.contains(&"--include-partial-messages".to_string()));
        assert!(
            params
                .windows(2)
                .any(|w| w == ["--permission-mode", "bypassPermissions"])
        );
        assert!(params.contains(&"--verbatim".to_string()));
        assert!(!params.iter().any(|p| p == "--model"));
        assert!(!params.iter().any(|p| p == "--reasoning-effort"));
    }

    #[test]
    fn shared_log_processor_does_not_enable_claude_control_flags() {
        let params = params(&Grok::default());
        for flag in [
            "--input-format",
            "--permission-prompt-tool",
            "--disallowedTools",
        ] {
            assert!(!params.iter().any(|arg| arg == flag), "{flag}");
        }
    }

    #[test]
    fn command_includes_model_and_effort_overrides() {
        let grok = Grok {
            model: Some("grok-4.6".to_string()),
            reasoning_effort: Some(ReasoningEffort::Xhigh),
            ..Grok::default()
        };
        let params = params(&grok);
        assert!(params.windows(2).any(|w| w == ["--model", "grok-4.6"]));
        assert!(
            params
                .windows(2)
                .any(|w| w == ["--reasoning-effort", "xhigh"])
        );
    }

    #[test]
    fn prompt_and_resume_flags_are_appended_after_fixed_params() {
        let parts = Grok::default()
            .build_command_builder()
            .unwrap()
            .build_follow_up(&[
                "--resume".to_string(),
                "sess-1".to_string(),
                "--fork-session".to_string(),
                "--single".to_string(),
                "fix the bug".to_string(),
            ])
            .unwrap();
        let rendered = format!("{parts:?}");
        assert!(
            rendered.contains(
                "\"--resume\", \"sess-1\", \"--fork-session\", \"--single\", \"fix the bug\""
            ),
            "{rendered}"
        );
    }

    #[test]
    fn empty_auth_file_is_not_a_login() {
        let dir = std::env::temp_dir().join(format!("chro-grok-auth-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("auth.json");
        std::fs::write(&path, "{}").unwrap();
        assert!(grok_logged_in_timestamp(&path).is_none());
        std::fs::write(&path, r#"{"https://auth.x.ai::abc":{"token":"x"}}"#).unwrap();
        assert!(grok_logged_in_timestamp(&path).is_some());
        std::fs::remove_dir_all(&dir).ok();
    }
}
